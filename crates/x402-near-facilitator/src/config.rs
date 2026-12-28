use std::env;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use url::Url;
use zeroize::Zeroizing;

const MAINNET: &str = "near:mainnet";
const TESTNET: &str = "near:testnet";

pub const NEAR_MAINNET_USDC: &str =
    "17208628f84f5d6ad33f0da3bbbeb27ffcb398eac501a31bd6ad2011e36133a1";
pub const NEAR_TESTNET_USDC: &str =
    "3e2210e1184b45b64c8a434c0a7e7b23cc04ea7eb7a6c3c32520d03d4afcb8af";
pub const BASE_MAINNET_USDC: &str = "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913";
pub const BASE_SEPOLIA_USDC: &str = "0x036cbd53842c5426634e7929541ec2318f3dcf7e";

/// Return the canonical Circle USDC asset for one supported network profile.
#[must_use]
pub fn canonical_usdc_asset(network: &str) -> Option<&'static str> {
    match network {
        MAINNET => Some(NEAR_MAINNET_USDC),
        TESTNET => Some(NEAR_TESTNET_USDC),
        "eip155:8453" => Some(BASE_MAINNET_USDC),
        "eip155:84532" => Some(BASE_SEPOLIA_USDC),
        _ => None,
    }
}

/// Return the exact token EIP-712 domain for a supported Base profile.
#[must_use]
pub fn canonical_eip712_domain(network: &str) -> Option<(&'static str, &'static str)> {
    match network {
        "eip155:8453" => Some(("USD Coin", "2")),
        "eip155:84532" => Some(("USDC", "2")),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Environment {
    Mainnet,
    Testnet,
}

/// The settlement chain family an instance serves. It selects the provider and
/// the chain-specific validation/parsing. NEAR is the default so existing
/// configs parse unchanged; `eip155` selects the Base/EVM provider and policy.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum ChainKind {
    /// NEAR (NEP-366 signed-delegate settlement).
    #[default]
    Near,
    /// EVM / eip155 (ERC-3009 `transferWithAuthorization`).
    Eip155,
}

impl ChainKind {
    /// The `settlements.chain_kind` text discriminator this chain writes.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Near => "near",
            Self::Eip155 => "eip155",
        }
    }
}

impl Environment {
    pub const fn network(self) -> &'static str {
        match self {
            Self::Mainnet => MAINNET,
            Self::Testnet => TESTNET,
        }
    }

    pub const fn api_key_label(self) -> &'static str {
        match self {
            Self::Mainnet => "live",
            Self::Testnet => "test",
        }
    }

    pub const fn default_client_budget(self) -> &'static str {
        match self {
            // 0.10 NEAR and 1 NEAR, respectively.
            Self::Mainnet => "100000000000000000000000",
            Self::Testnet => "1000000000000000000000000",
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(missing_debug_implementations)]
pub struct ServiceConfig {
    pub environment: Environment,
    #[serde(default)]
    pub chain_kind: ChainKind,
    pub network: String,
    pub bind_address: SocketAddr,
    pub primary_rpc_url: Url,
    pub backup_rpc_url: Url,
    pub asset: String,
    pub asset_symbol: String,
    pub minimum_amount: String,
    pub relayer_account_id: String,
    pub max_inner_gas: u64,
    #[serde(default = "default_database_connections")]
    pub database_max_connections: u32,
    #[serde(default)]
    pub request_limits: RequestLimits,
    pub sponsorship: SponsorshipConfig,
    #[serde(default)]
    pub payment_identifier: PaymentIdentifierConfig,
    /// Accept legacy x402 v1 wire requests (translated to canonical v2
    /// internally) and advertise a v1 kind on `/supported`. Only meaningful
    /// for eip155 networks with a legacy alias ("base", "base-sepolia");
    /// rejected for NEAR configs, whose networks v1 never covered.
    #[serde(default)]
    pub accept_v1: bool,
    /// EVM (eip155) settlement parameters. Present iff `chain_kind` is `eip155`;
    /// omitted (and `None`) for NEAR configs so they parse unchanged.
    #[serde(default)]
    pub eip155: Option<Eip155Config>,
    /// NEAR Intents delivery (`near-intents` over the client-submitted
    /// `transaction-proof` method). Off, and not advertised, unless present.
    /// Valid only on an eip155 mainnet instance: upstream defines the
    /// `transaction-proof` binding for EVM origins only, and the 1Click
    /// backend serves mainnet assets only.
    #[serde(default)]
    pub near_intents: Option<NearIntentsConfig>,
}

/// Parameters of the `near-intents` asset delivery method.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NearIntentsConfig {
    /// HTTPS origin of the NEAR Intents 1Click Swap API.
    pub api_base_url: Url,
    /// The ED25519 key 1Click signs quotes with, as `ed25519:<base58>`. When
    /// set, a quote without a valid signature under it is never served.
    #[serde(default)]
    pub quote_signing_public_key: Option<String>,
    /// Destination assets this instance delivers. Exact rows, no wildcards.
    pub destinations: Vec<NearIntentsDestination>,
    /// The slippage range advertised on `/supported`, in basis points.
    pub slippage_tolerance_bps: SlippageToleranceConfig,
    /// The least `maxTimeoutSeconds` (deposit window) a resource server may ask.
    #[serde(default = "default_min_deposit_window_seconds")]
    pub min_deposit_window_seconds: u64,
    /// The greatest `maxTimeoutSeconds` (deposit window) a resource server may ask.
    #[serde(default = "default_max_deposit_window_seconds")]
    pub max_deposit_window_seconds: u64,
    /// How long an operation token stays redeemable after the refund deadline.
    #[serde(default = "default_token_grace_seconds")]
    pub token_grace_seconds: u64,
    /// Quotes one API client may mint per minute. Each allocates a live
    /// deposit address.
    #[serde(default = "default_quotes_per_minute")]
    pub quotes_per_minute: u32,
    /// Timeout of one 1Click request.
    #[serde(default = "default_near_intents_timeout_seconds")]
    pub request_timeout_seconds: u64,
    /// Optional 1Click referral tag.
    #[serde(default)]
    pub referral: Option<String>,
}

/// One destination asset: a mainnet network and its canonical Circle USDC.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NearIntentsDestination {
    pub network: String,
    pub asset: String,
}

/// Slippage tolerance bounds in basis points: `min <= default <= max`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SlippageToleranceConfig {
    pub min: u32,
    pub max: u32,
    pub default: u32,
}

/// EVM-specific settlement parameters, selected when `chain_kind` is `eip155`.
/// The shared [`ServiceConfig`] fields carry the rest (RPC URLs, USDC asset,
/// signer identity, sponsorship/gas budgets); this block holds only what has no
/// NEAR analog.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Eip155Config {
    /// EVM chain id (Base mainnet `8453`, Base Sepolia `84532`). Must agree with
    /// `network` (`eip155:<chain_id>`) and the deployment `environment`.
    pub chain_id: u64,
    /// Confirmation depth a settlement must reach before it is trusted terminal.
    /// This is the reorg-safety policy; `1` accepts a single confirmation.
    pub required_confirmations: u64,
    /// Gas limit for the ERC-3009 `transferWithAuthorization` submission.
    pub gas_limit: u64,
    /// Hard EIP-1559 fee ceiling, in wei per gas. Dynamic fee estimates above
    /// this value are never signed.
    pub max_fee_per_gas_wei: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RequestLimits {
    pub body_bytes: usize,
    pub verify_per_minute: u32,
    pub settle_per_minute: u32,
    pub verify_timeout_seconds: u64,
    pub settle_timeout_seconds: u64,
    pub max_concurrent_verify: usize,
}

impl Default for RequestLimits {
    fn default() -> Self {
        Self {
            body_bytes: 65_536,
            verify_per_minute: 60,
            settle_per_minute: 10,
            verify_timeout_seconds: 15,
            settle_timeout_seconds: 60,
            max_concurrent_verify: 64,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SponsorshipConfig {
    pub global_daily_yocto_near: String,
    pub default_client_daily_yocto_near: String,
    pub reservation_yocto_near: String,
    pub balance_warning_yocto_near: String,
    pub balance_hard_stop_yocto_near: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PaymentIdentifierConfig {
    pub required: bool,
    pub min_length: usize,
    pub max_length: usize,
}

impl Default for PaymentIdentifierConfig {
    fn default() -> Self {
        Self {
            required: false,
            min_length: 16,
            max_length: 128,
        }
    }
}

#[derive(Clone)]
#[allow(missing_debug_implementations)]
pub struct SecretFiles {
    pub database_url: PathBuf,
    pub database_direct_url: PathBuf,
    pub relayer_key: PathBuf,
    pub api_key_pepper: PathBuf,
    pub primary_rpc_url: Option<PathBuf>,
    pub backup_rpc_url: Option<PathBuf>,
    /// The 1Click partner API key. Required when `near_intents` is configured.
    pub near_intents_api_key: Option<PathBuf>,
    /// The current operation-token key, `<keyId>:<64 hex>`. Required when
    /// `near_intents` is configured.
    pub near_intents_token_key: Option<PathBuf>,
    /// The previous operation-token key, kept verify-only during a rotation.
    pub near_intents_previous_token_key: Option<PathBuf>,
}

#[allow(missing_debug_implementations)]
pub struct RuntimeSecrets {
    pub database_url: Zeroizing<String>,
    pub database_direct_url: Zeroizing<String>,
    pub relayer_key: Zeroizing<String>,
    pub api_key_pepper: Zeroizing<String>,
    pub primary_rpc_url: Option<Zeroizing<String>>,
    pub backup_rpc_url: Option<Zeroizing<String>>,
    pub near_intents_api_key: Option<Zeroizing<String>>,
    pub near_intents_token_key: Option<Zeroizing<String>>,
    pub near_intents_previous_token_key: Option<Zeroizing<String>>,
}

#[derive(Clone)]
#[allow(missing_debug_implementations)]
pub struct OtelConfig {
    pub endpoint: Url,
    pub headers_file: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("failed to read config file: {0}")]
    Read(#[from] std::io::Error),
    #[error("invalid config JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("missing required environment variable {0}")]
    MissingEnvironment(&'static str),
    #[error("invalid environment variable {name}: {message}")]
    Environment { name: &'static str, message: String },
    #[error("invalid configuration: {0}")]
    Invalid(String),
    #[error("secret file {path} has group or world permissions")]
    InsecureSecretMode { path: PathBuf },
    #[error("secret path {path} must be a regular file, not a symlink or special file")]
    InvalidSecretFileType { path: PathBuf },
}

impl ServiceConfig {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        let bytes = std::fs::read(path)?;
        let config: Self = serde_json::from_slice(&bytes)?;
        config.validate()?;
        Ok(config)
    }

    /// Replace either non-secret configured RPC URL with a URL read from a
    /// protected credential file, then re-run the complete configuration
    /// validation. Authenticated providers commonly carry their API key in the
    /// URL path, so the secret value must never be accepted inline in JSON,
    /// process arguments, or an ordinary environment variable.
    pub fn apply_rpc_url_overrides(
        &mut self,
        primary_rpc_url: Option<&str>,
        backup_rpc_url: Option<&str>,
    ) -> Result<(), ConfigError> {
        if let Some(value) = primary_rpc_url {
            self.primary_rpc_url = parse_secret_rpc_url("PRIMARY_RPC_URL_FILE", value)?;
        }
        if let Some(value) = backup_rpc_url {
            self.backup_rpc_url = parse_secret_rpc_url("BACKUP_RPC_URL_FILE", value)?;
        }
        self.validate()
    }

    // Keep launch-policy validation in one ordered, auditable sequence.
    #[allow(clippy::too_many_lines)]
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.primary_rpc_url == self.backup_rpc_url {
            return Err(ConfigError::Invalid(
                "primary_rpc_url and backup_rpc_url must be independent".to_owned(),
            ));
        }
        if self.primary_rpc_url.host_str() == self.backup_rpc_url.host_str() {
            return Err(ConfigError::Invalid(
                "primary_rpc_url and backup_rpc_url must use different hosts".to_owned(),
            ));
        }
        if self.primary_rpc_url.scheme() != "https" || self.backup_rpc_url.scheme() != "https" {
            return Err(ConfigError::Invalid(
                "production RPC URLs must use HTTPS".to_owned(),
            ));
        }
        if !self.bind_address.ip().is_loopback() {
            return Err(ConfigError::Invalid(
                "bind_address must be loopback; expose the service through the hardened proxy"
                    .to_owned(),
            ));
        }
        for (name, value) in [
            ("minimum_amount", self.minimum_amount.as_str()),
            (
                "sponsorship.global_daily_yocto_near",
                self.sponsorship.global_daily_yocto_near.as_str(),
            ),
            (
                "sponsorship.default_client_daily_yocto_near",
                self.sponsorship.default_client_daily_yocto_near.as_str(),
            ),
            (
                "sponsorship.reservation_yocto_near",
                self.sponsorship.reservation_yocto_near.as_str(),
            ),
            (
                "sponsorship.balance_warning_yocto_near",
                self.sponsorship.balance_warning_yocto_near.as_str(),
            ),
            (
                "sponsorship.balance_hard_stop_yocto_near",
                self.sponsorship.balance_hard_stop_yocto_near.as_str(),
            ),
        ] {
            validate_unsigned_decimal(name, value)?;
        }
        if self.asset_symbol != "USDC" {
            return Err(ConfigError::Invalid(
                "asset_symbol must be USDC for the launch policy".to_owned(),
            ));
        }
        if compare_decimal(&self.minimum_amount, "1000").is_lt() {
            return Err(ConfigError::Invalid(
                "minimum_amount must be at least 1000 atomic USDC".to_owned(),
            ));
        }
        if !compare_decimal(
            &self.sponsorship.balance_hard_stop_yocto_near,
            &self.sponsorship.balance_warning_yocto_near,
        )
        .is_lt()
        {
            return Err(ConfigError::Invalid(
                "sponsorship.balance_hard_stop_yocto_near must be below the warning threshold"
                    .to_owned(),
            ));
        }
        if compare_decimal(
            &self.sponsorship.reservation_yocto_near,
            &self.sponsorship.default_client_daily_yocto_near,
        )
        .is_gt()
            || compare_decimal(
                &self.sponsorship.reservation_yocto_near,
                &self.sponsorship.global_daily_yocto_near,
            )
            .is_gt()
        {
            return Err(ConfigError::Invalid(
                "sponsorship reservation must not exceed either daily cap".to_owned(),
            ));
        }
        if self.request_limits.body_bytes != 65_536 {
            return Err(ConfigError::Invalid(
                "request_limits.body_bytes must be exactly 65536".to_owned(),
            ));
        }
        if self.database_max_connections == 0
            || self.request_limits.verify_per_minute == 0
            || self.request_limits.settle_per_minute == 0
            || self.request_limits.verify_timeout_seconds == 0
            || self.request_limits.settle_timeout_seconds == 0
            || self.request_limits.max_concurrent_verify == 0
        {
            return Err(ConfigError::Invalid(
                "database and request limits must be positive".to_owned(),
            ));
        }
        if self.payment_identifier.min_length != 16 || self.payment_identifier.max_length != 128 {
            return Err(ConfigError::Invalid(
                "payment_identifier bounds must match the x402 extension (16..=128)".to_owned(),
            ));
        }
        if self.accept_v1 && self.chain_kind == ChainKind::Near {
            return Err(ConfigError::Invalid(
                "accept_v1 requires an eip155 chain_kind (x402 v1 never covered NEAR)".to_owned(),
            ));
        }
        match self.chain_kind {
            ChainKind::Near => self.validate_near(),
            ChainKind::Eip155 => self.validate_eip155(),
        }?;
        self.validate_near_intents()
    }

    /// Policy for the optional `near_intents` block. Runs after the chain
    /// policy, so the origin network and asset are already known canonical.
    fn validate_near_intents(&self) -> Result<(), ConfigError> {
        let invalid = |message: &str| Err(ConfigError::Invalid(message.to_owned()));

        let Some(near_intents) = &self.near_intents else {
            return Ok(());
        };
        if self.chain_kind != ChainKind::Eip155 {
            return invalid(
                "near_intents requires an eip155 chain_kind: upstream defines the \
                 transaction-proof binding for EVM origin networks only",
            );
        }
        if self.environment != Environment::Mainnet {
            return invalid(
                "near_intents requires a mainnet environment: 1Click serves mainnet assets only",
            );
        }
        let origin_asset = self.asset.to_ascii_lowercase();
        if crate::near_intents::oneclick::asset_id(&self.network, &origin_asset).is_none() {
            return invalid("near_intents has no pinned 1Click asset for this network and asset");
        }
        validate_https_origin("near_intents.api_base_url", &near_intents.api_base_url)?;
        if let Some(key) = &near_intents.quote_signing_public_key {
            // The curve is named explicitly; a bare base58 string is refused
            // rather than assumed to be ED25519.
            let parsed = key
                .starts_with("ed25519:")
                .then(|| key.parse::<near_crypto::PublicKey>().ok())
                .flatten();
            if !parsed.is_some_and(|key| matches!(key.key_type(), near_crypto::KeyType::ED25519)) {
                return invalid(
                    "near_intents.quote_signing_public_key must be an ed25519:<base58> public key",
                );
            }
        }
        if near_intents.destinations.is_empty() {
            return invalid("near_intents.destinations must name at least one destination");
        }
        for (index, destination) in near_intents.destinations.iter().enumerate() {
            if destination.network == self.network {
                return invalid("near_intents.destinations must differ from the origin network");
            }
            if network_environment(&destination.network) != Some(Environment::Mainnet)
                || canonical_usdc_asset(&destination.network) != Some(destination.asset.as_str())
                || crate::near_intents::oneclick::asset_id(&destination.network, &destination.asset)
                    .is_none()
            {
                return invalid(
                    "near_intents.destinations entries must be a supported mainnet network \
                     and its canonical Circle USDC asset",
                );
            }
            if near_intents.destinations[..index].contains(destination) {
                return invalid("near_intents.destinations must not repeat an entry");
            }
        }
        near_intents.validate_limits(self.request_limits.settle_timeout_seconds)
    }

    /// EVM-specific configuration policy: the eip155 block presence, network /
    /// chain-id / environment agreement, the canonical Base USDC contract, and
    /// the EVM signer + gas parameters. The chain-agnostic launch policy (RPC
    /// independence, HTTPS, loopback bind, USDC symbol, sponsorship thresholds)
    /// is enforced in [`Self::validate`] before this runs.
    fn validate_eip155(&self) -> Result<(), ConfigError> {
        // Base only (per the launch decision): mainnet 8453, Sepolia 84532, with
        // Circle's canonical USDC on each. Bind the tier to a specific chain so a
        // testnet deploy can never point at mainnet USDC (or vice versa).
        const MAX_JOURNALED_CONFIRMATIONS: u64 = 2_147_483_647;
        let (expected_chain_id, expected_usdc) = match self.environment {
            Environment::Mainnet => (8453_u64, BASE_MAINNET_USDC),
            Environment::Testnet => (84532_u64, BASE_SEPOLIA_USDC),
        };

        let Some(eip155) = &self.eip155 else {
            return Err(ConfigError::Invalid(
                "eip155 chain_kind requires an eip155 configuration block".to_owned(),
            ));
        };
        if eip155.chain_id != expected_chain_id {
            return Err(ConfigError::Invalid(format!(
                "eip155.chain_id must be {expected_chain_id} for environment {:?}",
                self.environment
            )));
        }
        if self.network != format!("eip155:{expected_chain_id}") {
            return Err(ConfigError::Invalid(format!(
                "network must be eip155:{expected_chain_id} for environment {:?}",
                self.environment
            )));
        }
        if !self.asset.eq_ignore_ascii_case(expected_usdc) {
            return Err(ConfigError::Invalid(format!(
                "asset must be the canonical Circle USDC contract {expected_usdc} for {}",
                self.network
            )));
        }
        if !is_evm_address(&self.relayer_account_id) {
            return Err(ConfigError::Invalid(
                "relayer_account_id must be the EVM signer's 0x address".to_owned(),
            ));
        }
        // max_inner_gas is a NEAR gas ceiling with no EVM meaning; require the
        // sentinel 0 so an EVM config never silently carries a stale NEAR value.
        if self.max_inner_gas != 0 {
            return Err(ConfigError::Invalid(
                "max_inner_gas must be 0 for eip155 (EVM has no inner-gas ceiling)".to_owned(),
            ));
        }
        if eip155.required_confirmations == 0 {
            return Err(ConfigError::Invalid(
                "eip155.required_confirmations must be at least 1".to_owned(),
            ));
        }
        if eip155.required_confirmations > MAX_JOURNALED_CONFIRMATIONS {
            return Err(ConfigError::Invalid(
                "eip155.required_confirmations must fit a signed 32-bit journal field".to_owned(),
            ));
        }
        // A transferWithAuthorization settlement is ~60k–100k gas; bound the limit
        // to a sane band so a typo cannot under-fund or wildly over-reserve.
        if !(21_000..=1_000_000).contains(&eip155.gas_limit) {
            return Err(ConfigError::Invalid(
                "eip155.gas_limit must be between 21000 and 1000000".to_owned(),
            ));
        }
        validate_unsigned_decimal("eip155.max_fee_per_gas_wei", &eip155.max_fee_per_gas_wei)?;
        let max_fee_per_gas = eip155.max_fee_per_gas_wei.parse::<u128>().map_err(|_| {
            ConfigError::Invalid(
                "eip155.max_fee_per_gas_wei must fit an unsigned 128-bit integer".to_owned(),
            )
        })?;
        if max_fee_per_gas == 0 {
            return Err(ConfigError::Invalid(
                "eip155.max_fee_per_gas_wei must be positive".to_owned(),
            ));
        }
        let maximum_l2_fee = u128::from(eip155.gas_limit)
            .checked_mul(max_fee_per_gas)
            .ok_or_else(|| {
                ConfigError::Invalid(
                    "eip155 gas limit multiplied by max fee per gas overflows".to_owned(),
                )
            })?;
        let reservation = self
            .sponsorship
            .reservation_yocto_near
            .parse::<u128>()
            .map_err(|_| {
                ConfigError::Invalid(
                    "eip155 sponsorship reservation must fit an unsigned 128-bit integer"
                        .to_owned(),
                )
            })?;
        if reservation <= maximum_l2_fee {
            return Err(ConfigError::Invalid(
                "eip155 sponsorship reservation must exceed gas_limit × \
                 max_fee_per_gas_wei so L1 data fees remain reserved"
                    .to_owned(),
            ));
        }
        Ok(())
    }

    /// NEAR-specific configuration policy: network identity, the canonical USDC
    /// contract, NEAR account-id shapes, and the sponsored-gas ceiling. The EVM
    /// counterpart (`validate_eip155`) enforces the matching Base policy.
    fn validate_near(&self) -> Result<(), ConfigError> {
        const MAX_INNER_GAS: u64 = 30_000_000_000_000;
        if self.network != self.environment.network() {
            return Err(ConfigError::Invalid(format!(
                "network {} does not match environment {:?}",
                self.network, self.environment
            )));
        }
        let expected_asset = match self.environment {
            Environment::Mainnet => NEAR_MAINNET_USDC,
            Environment::Testnet => NEAR_TESTNET_USDC,
        };
        if self.asset != expected_asset {
            return Err(ConfigError::Invalid(format!(
                "asset must be the canonical Circle USDC contract for {}",
                self.network
            )));
        }
        self.asset
            .parse::<near_primitives::types::AccountId>()
            .map_err(|error| ConfigError::Invalid(format!("invalid asset account ID: {error}")))?;
        self.relayer_account_id
            .parse::<near_primitives::types::AccountId>()
            .map_err(|error| {
                ConfigError::Invalid(format!("invalid relayer_account_id: {error}"))
            })?;
        if self.max_inner_gas != MAX_INNER_GAS {
            return Err(ConfigError::Invalid(
                "max_inner_gas must be exactly 30000000000000 for the launch policy".to_owned(),
            ));
        }
        Ok(())
    }

    pub fn policy_snapshot(&self) -> serde_json::Value {
        let eip155 = self.eip155.as_ref().map(|config| {
            serde_json::json!({
                "chainId": config.chain_id,
                "requiredConfirmations": config.required_confirmations,
                "gasLimit": config.gas_limit,
                "maxFeePerGasWei": config.max_fee_per_gas_wei,
            })
        });
        serde_json::json!({
            "chainKind": self.chain_kind.as_str(),
            "network": self.network,
            "asset": self.asset,
            "minimumAmount": self.minimum_amount,
            "maxInnerGas": self.max_inner_gas,
            "reservationYoctoNear": self.sponsorship.reservation_yocto_near,
            "eip155": eip155,
        })
    }
}

impl NearIntentsConfig {
    /// The block's own bounds, which do not depend on the instance's chain.
    fn validate_limits(&self, settle_timeout_seconds: u64) -> Result<(), ConfigError> {
        const MAX_SLIPPAGE_BPS: u32 = 10_000;
        const MIN_DEPOSIT_WINDOW_SECONDS: u64 = 60;
        const MAX_DEPOSIT_WINDOW_SECONDS: u64 = 86_400;
        const MAX_TOKEN_GRACE_SECONDS: u64 = 30 * 86_400;
        const MAX_REQUEST_TIMEOUT_SECONDS: u64 = 30;
        let invalid = |message: &str| Err(ConfigError::Invalid(message.to_owned()));

        let slippage = self.slippage_tolerance_bps;
        if slippage.min > slippage.default
            || slippage.default > slippage.max
            || slippage.max > MAX_SLIPPAGE_BPS
        {
            return invalid(
                "near_intents.slippage_tolerance_bps must satisfy min <= default <= max <= 10000",
            );
        }
        if self.min_deposit_window_seconds < MIN_DEPOSIT_WINDOW_SECONDS
            || self.max_deposit_window_seconds > MAX_DEPOSIT_WINDOW_SECONDS
            || self.min_deposit_window_seconds > self.max_deposit_window_seconds
        {
            return invalid(
                "near_intents deposit window must satisfy 60 <= min <= max <= 86400 seconds",
            );
        }
        if self.token_grace_seconds < crate::near_intents::token::MIN_GRACE_SECONDS
            || self.token_grace_seconds > MAX_TOKEN_GRACE_SECONDS
        {
            return invalid(
                "near_intents.token_grace_seconds must be between 86400 (24 hours) and 2592000",
            );
        }
        if self.quotes_per_minute == 0 {
            return invalid("near_intents.quotes_per_minute must be positive");
        }
        if self.request_timeout_seconds == 0
            || self.request_timeout_seconds > MAX_REQUEST_TIMEOUT_SECONDS
            // A settlement makes at most two 1Click calls; both must fit
            // inside the settle deadline with room for the chain reads.
            || self.request_timeout_seconds.saturating_mul(2)
                >= settle_timeout_seconds
        {
            return invalid(
                "near_intents.request_timeout_seconds must be 1..=30 and under half of \
                 request_limits.settle_timeout_seconds",
            );
        }
        if let Some(referral) = &self.referral
            && (referral.len() > 57
                || referral.split(['-', '_', '.']).any(|part| {
                    part.is_empty()
                        || !part
                            .bytes()
                            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
                }))
        {
            return invalid(
                "near_intents.referral must be 1..=57 lowercase letters or digits with single '-', '_' or '.' separators",
            );
        }
        Ok(())
    }

    /// The validated runtime settings of the method for `config`.
    ///
    /// # Errors
    ///
    /// Returns an error when `config.minimum_amount` does not fit the range
    /// the settlement engine carries amounts in.
    pub fn settings(
        &self,
        config: &ServiceConfig,
    ) -> Result<crate::near_intents::engine::Settings, ConfigError> {
        use crate::near_intents::engine::{DestinationAsset, Settings, SlippageBounds};

        let minimum_amount = config.minimum_amount.parse::<u128>().map_err(|_| {
            ConfigError::Invalid("minimum_amount must fit an unsigned 128-bit integer".to_owned())
        })?;
        Ok(Settings {
            network: config.network.clone(),
            asset: config.asset.to_ascii_lowercase(),
            destinations: self
                .destinations
                .iter()
                .map(|destination| DestinationAsset {
                    network: destination.network.clone(),
                    asset: destination.asset.clone(),
                })
                .collect(),
            slippage: SlippageBounds {
                min: self.slippage_tolerance_bps.min,
                max: self.slippage_tolerance_bps.max,
                default: self.slippage_tolerance_bps.default,
            },
            min_deposit_window_seconds: self.min_deposit_window_seconds,
            max_deposit_window_seconds: self.max_deposit_window_seconds,
            token_grace_seconds: self.token_grace_seconds,
            minimum_amount,
            quotes_per_minute: self.quotes_per_minute,
            referral: self.referral.clone(),
        })
    }
}

impl SecretFiles {
    pub fn from_environment() -> Result<Self, ConfigError> {
        let database_url = required_path("DATABASE_URL_FILE")?;
        let database_direct_url =
            optional_path("DATABASE_DIRECT_URL_FILE").unwrap_or_else(|| database_url.clone());
        Ok(Self {
            database_url,
            database_direct_url,
            relayer_key: required_path("RELAYER_KEY_FILE")?,
            api_key_pepper: required_path("API_KEY_PEPPER_FILE")?,
            primary_rpc_url: optional_path("PRIMARY_RPC_URL_FILE"),
            backup_rpc_url: optional_path("BACKUP_RPC_URL_FILE"),
            near_intents_api_key: optional_path("NEAR_INTENTS_API_KEY_FILE"),
            near_intents_token_key: optional_path("NEAR_INTENTS_TOKEN_KEY_FILE"),
            near_intents_previous_token_key: optional_path("NEAR_INTENTS_PREVIOUS_TOKEN_KEY_FILE"),
        })
    }

    pub fn load(&self) -> Result<RuntimeSecrets, ConfigError> {
        Ok(RuntimeSecrets {
            database_url: read_secret(&self.database_url)?,
            database_direct_url: read_secret(&self.database_direct_url)?,
            relayer_key: read_secret(&self.relayer_key)?,
            api_key_pepper: read_secret(&self.api_key_pepper)?,
            primary_rpc_url: self
                .primary_rpc_url
                .as_deref()
                .map(read_secret)
                .transpose()?,
            backup_rpc_url: self
                .backup_rpc_url
                .as_deref()
                .map(read_secret)
                .transpose()?,
            near_intents_api_key: self
                .near_intents_api_key
                .as_deref()
                .map(read_secret)
                .transpose()?,
            near_intents_token_key: self
                .near_intents_token_key
                .as_deref()
                .map(read_secret)
                .transpose()?,
            near_intents_previous_token_key: self
                .near_intents_previous_token_key
                .as_deref()
                .map(read_secret)
                .transpose()?,
        })
    }
}

impl OtelConfig {
    pub fn from_environment() -> Result<Option<Self>, ConfigError> {
        let endpoint = env::var("OTEL_EXPORTER_OTLP_ENDPOINT").ok();
        let headers_file = optional_path("OTEL_EXPORTER_OTLP_HEADERS_FILE");
        match (endpoint, headers_file) {
            (None, None) => Ok(None),
            (Some(endpoint), Some(headers_file)) => {
                let endpoint = Url::parse(&endpoint).map_err(|error| ConfigError::Environment {
                    name: "OTEL_EXPORTER_OTLP_ENDPOINT",
                    message: error.to_string(),
                })?;
                validate_otel_endpoint(&endpoint)?;
                Ok(Some(Self {
                    endpoint,
                    headers_file,
                }))
            }
            _ => Err(ConfigError::Invalid(
                "OTLP is enabled only when both OTEL_EXPORTER_OTLP_ENDPOINT and \
                 OTEL_EXPORTER_OTLP_HEADERS_FILE are set"
                    .to_owned(),
            )),
        }
    }
}

/// Require an HTTPS origin: no credentials, path, query, or fragment. A
/// credentialed client must never be pointed at a URL that could carry or
/// redirect its secret somewhere unintended.
fn validate_https_origin(name: &str, url: &Url) -> Result<(), ConfigError> {
    if url.scheme() != "https"
        || url.host_str().is_none()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(ConfigError::Invalid(format!(
            "{name} must be an HTTPS origin without credentials, a path, query, or fragment"
        )));
    }
    Ok(())
}

fn validate_otel_endpoint(endpoint: &Url) -> Result<(), ConfigError> {
    if endpoint.scheme() != "https" {
        return Err(ConfigError::Invalid(
            "OTEL_EXPORTER_OTLP_ENDPOINT must use HTTPS".to_owned(),
        ));
    }
    if endpoint.path() != "/"
        || endpoint.query().is_some()
        || endpoint.fragment().is_some()
        || !endpoint.username().is_empty()
        || endpoint.password().is_some()
    {
        return Err(ConfigError::Invalid(
            "OTEL_EXPORTER_OTLP_ENDPOINT must be an HTTPS origin without \
             credentials, a path, query, or fragment"
                .to_owned(),
        ));
    }
    Ok(())
}

fn parse_secret_rpc_url(name: &'static str, value: &str) -> Result<Url, ConfigError> {
    let url = Url::parse(value).map_err(|_| ConfigError::Environment {
        name,
        message: "credential must contain one valid absolute URL".to_owned(),
    })?;
    if url.scheme() != "https" {
        return Err(ConfigError::Environment {
            name,
            message: "credential URL must use HTTPS".to_owned(),
        });
    }
    Ok(url)
}

pub fn read_secret(path: &Path) -> Result<Zeroizing<String>, ConfigError> {
    ensure_private_mode(path)?;
    let bytes = std::fs::read(path)?;
    if bytes.len() > 65_536 {
        return Err(ConfigError::Invalid(format!(
            "secret file {} is unexpectedly large",
            path.display()
        )));
    }
    let value = String::from_utf8(bytes).map_err(|error| {
        ConfigError::Invalid(format!(
            "secret file {} is not UTF-8: {error}",
            path.display()
        ))
    })?;
    let value = if let Some(value) = value.strip_suffix("\r\n") {
        value
    } else if let Some(value) = value.strip_suffix('\n') {
        value
    } else {
        return Err(ConfigError::Invalid(format!(
            "secret file {} must end with exactly one newline",
            path.display()
        )));
    };
    if value.is_empty() || value.chars().any(char::is_whitespace) {
        return Err(ConfigError::Invalid(format!(
            "secret file {} is empty or contains non-terminal whitespace",
            path.display()
        )));
    }
    Ok(Zeroizing::new(value.to_owned()))
}

fn required_path(name: &'static str) -> Result<PathBuf, ConfigError> {
    optional_path(name).ok_or(ConfigError::MissingEnvironment(name))
}

fn optional_path(name: &'static str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(unix)]
fn ensure_private_mode(path: &Path) -> Result<(), ConfigError> {
    use std::os::unix::fs::PermissionsExt;

    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() {
        return Err(ConfigError::InvalidSecretFileType {
            path: path.to_owned(),
        });
    }
    // systemd's LoadCredential materializes secrets under $CREDENTIALS_DIRECTORY
    // as 0440 root:root guarded by a POSIX ACL that grants read access only to
    // the service user. stat's group bits then report the ACL mask rather than
    // real group access, so the raw-mode check below would reject a file that
    // is in fact isolated to this process. Trust systemd's own credentials
    // directory; every other path stays strictly owner-only.
    if is_within_systemd_credentials(path) {
        return Ok(());
    }
    let mode = metadata.permissions().mode();
    if mode & 0o077 != 0 {
        return Err(ConfigError::InsecureSecretMode {
            path: path.to_owned(),
        });
    }
    Ok(())
}

#[cfg(unix)]
fn is_within_systemd_credentials(path: &Path) -> bool {
    // $CREDENTIALS_DIRECTORY is set only by systemd and always points at the
    // per-unit ramfs mount that holds LoadCredential secrets.
    match env::var_os("CREDENTIALS_DIRECTORY") {
        Some(dir) => path_is_within(&PathBuf::from(dir), path),
        None => false,
    }
}

#[cfg(unix)]
fn path_is_within(directory: &Path, path: &Path) -> bool {
    if directory.as_os_str().is_empty() {
        return false;
    }
    // Resolve `..` components and symlinked parents on both sides before
    // comparing; a lexical prefix test would let `$CREDENTIALS_DIRECTORY/../x`
    // claim the exception. Fail closed when either side cannot be resolved so
    // the caller applies the strict owner-only mode check instead.
    let (Ok(directory), Ok(path)) = (
        std::fs::canonicalize(directory),
        std::fs::canonicalize(path),
    ) else {
        return false;
    };
    path.starts_with(directory)
}

#[cfg(not(unix))]
fn ensure_private_mode(_path: &Path) -> Result<(), ConfigError> {
    Ok(())
}

/// The deployment tier a CAIP-2 network belongs to, or `None` if the network is
/// not one this facilitator family serves. Used by admin tooling to gate a
/// payee's network against a client's environment without assuming NEAR (the
/// tier is chain-agnostic; both `near:testnet` and `eip155:84532` are testnet).
#[must_use]
pub fn network_environment(network: &str) -> Option<Environment> {
    match network {
        MAINNET | "eip155:8453" => Some(Environment::Mainnet),
        TESTNET | "eip155:84532" => Some(Environment::Testnet),
        _ => None,
    }
}

/// Whether `value` is a syntactically valid EVM address: `0x` followed by
/// exactly 40 hex digits. Case is not checked (EIP-55 checksums are accepted in
/// either case); on-chain identity is case-insensitive.
#[must_use]
pub fn is_evm_address(value: &str) -> bool {
    value
        .strip_prefix("0x")
        .is_some_and(|hex| hex.len() == 40 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn validate_unsigned_decimal(name: &str, value: &str) -> Result<(), ConfigError> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(ConfigError::Invalid(format!(
            "{name} must be an unsigned base-10 integer string"
        )));
    }
    Ok(())
}

fn compare_decimal(left: &str, right: &str) -> std::cmp::Ordering {
    let left = left.trim_start_matches('0');
    let right = right.trim_start_matches('0');
    let left = if left.is_empty() { "0" } else { left };
    let right = if right.is_empty() { "0" } else { right };
    left.len()
        .cmp(&right.len())
        .then_with(|| left.as_bytes().cmp(right.as_bytes()))
}

const fn default_database_connections() -> u32 {
    10
}

const fn default_min_deposit_window_seconds() -> u64 {
    60
}

const fn default_max_deposit_window_seconds() -> u64 {
    3600
}

const fn default_token_grace_seconds() -> u64 {
    crate::near_intents::token::MIN_GRACE_SECONDS
}

const fn default_quotes_per_minute() -> u32 {
    10
}

const fn default_near_intents_timeout_seconds() -> u64 {
    10
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_mainnet_config() -> ServiceConfig {
        ServiceConfig {
            environment: Environment::Mainnet,
            chain_kind: ChainKind::Near,
            network: MAINNET.to_owned(),
            bind_address: SocketAddr::from(([127, 0, 0, 1], 8402)),
            primary_rpc_url: Url::parse("https://rpc.mainnet.fastnear.com")
                .unwrap_or_else(|_| std::process::abort()),
            backup_rpc_url: Url::parse("https://archival-rpc.mainnet.fastnear.com")
                .unwrap_or_else(|_| std::process::abort()),
            asset: "17208628f84f5d6ad33f0da3bbbeb27ffcb398eac501a31bd6ad2011e36133a1".to_owned(),
            asset_symbol: "USDC".to_owned(),
            minimum_amount: "1000".to_owned(),
            relayer_account_id: "x402-relayer.mike.near".to_owned(),
            max_inner_gas: 30_000_000_000_000,
            database_max_connections: 10,
            request_limits: RequestLimits::default(),
            sponsorship: SponsorshipConfig {
                global_daily_yocto_near: "500000000000000000000000".to_owned(),
                default_client_daily_yocto_near: "100000000000000000000000".to_owned(),
                reservation_yocto_near: "10000000000000000000000".to_owned(),
                balance_warning_yocto_near: "1000000000000000000000000".to_owned(),
                balance_hard_stop_yocto_near: "250000000000000000000000".to_owned(),
            },
            payment_identifier: PaymentIdentifierConfig::default(),
            accept_v1: false,
            eip155: None,
            near_intents: None,
        }
    }

    fn valid_base_sepolia_config() -> ServiceConfig {
        ServiceConfig {
            environment: Environment::Testnet,
            chain_kind: ChainKind::Eip155,
            network: "eip155:84532".to_owned(),
            bind_address: SocketAddr::from(([127, 0, 0, 1], 8404)),
            primary_rpc_url: Url::parse("https://sepolia.base.org")
                .unwrap_or_else(|_| std::process::abort()),
            backup_rpc_url: Url::parse("https://base-sepolia-rpc.publicnode.com")
                .unwrap_or_else(|_| std::process::abort()),
            asset: "0x036CbD53842c5426634e7929541eC2318f3dCF7e".to_owned(),
            asset_symbol: "USDC".to_owned(),
            minimum_amount: "1000".to_owned(),
            relayer_account_id: "0x51f2dbe5c2e1f3f0d9a5b6c7e8f9a0b1c2d3e4f5".to_owned(),
            max_inner_gas: 0,
            database_max_connections: 10,
            request_limits: RequestLimits::default(),
            sponsorship: SponsorshipConfig {
                // Wei gas budgets (the *_yocto_near names are v2 naming debt).
                global_daily_yocto_near: "500000000000000000".to_owned(),
                default_client_daily_yocto_near: "100000000000000000".to_owned(),
                reservation_yocto_near: "10000000000000000".to_owned(),
                balance_warning_yocto_near: "1000000000000000000".to_owned(),
                balance_hard_stop_yocto_near: "250000000000000000".to_owned(),
            },
            payment_identifier: PaymentIdentifierConfig::default(),
            accept_v1: true,
            eip155: Some(Eip155Config {
                chain_id: 84532,
                required_confirmations: 2,
                gas_limit: 120_000,
                max_fee_per_gas_wei: "1000000000".to_owned(),
            }),
            near_intents: None,
        }
    }

    #[test]
    fn accepts_launch_mainnet_policy() {
        assert!(valid_mainnet_config().validate().is_ok());
    }

    #[test]
    fn accepts_base_sepolia_eip155_policy() {
        // Includes `accept_v1: true`: the legacy-wire gate is valid on eip155.
        assert!(valid_base_sepolia_config().validate().is_ok());
    }

    #[test]
    fn protected_rpc_url_overrides_are_validated_after_application() {
        let mut config = valid_base_sepolia_config();
        assert!(
            config
                .apply_rpc_url_overrides(
                    Some("https://base-sepolia.g.alchemy.com/v2/not-a-real-key"),
                    None,
                )
                .is_ok()
        );
        assert_eq!(
            config.primary_rpc_url.host_str(),
            Some("base-sepolia.g.alchemy.com")
        );
        assert_eq!(
            config.backup_rpc_url.host_str(),
            Some("base-sepolia-rpc.publicnode.com")
        );
    }

    #[test]
    fn protected_rpc_url_errors_never_echo_secret_material() {
        let secret = "alchemy-secret-that-must-not-appear";
        let error = parse_secret_rpc_url(
            "PRIMARY_RPC_URL_FILE",
            &format!("not a url containing {secret}"),
        )
        .err()
        .unwrap_or_else(|| std::process::abort())
        .to_string();
        assert!(!error.contains(secret));

        let mut config = valid_base_sepolia_config();
        let error = config
            .apply_rpc_url_overrides(Some(&format!("http://example.invalid/{secret}")), None)
            .err()
            .unwrap_or_else(|| std::process::abort())
            .to_string();
        assert!(!error.contains(secret));
    }

    #[test]
    fn accept_v1_is_rejected_for_near_chain_kind() {
        let mut config = valid_mainnet_config();
        config.accept_v1 = true;
        assert!(config.validate().is_err());
    }

    fn valid_base_mainnet_config() -> ServiceConfig {
        let mut config = valid_base_sepolia_config();
        config.environment = Environment::Mainnet;
        config.network = "eip155:8453".to_owned();
        config.asset = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913".to_owned();
        config.primary_rpc_url = Url::parse("https://base-mainnet.public.blastapi.io")
            .unwrap_or_else(|_| std::process::abort());
        config.backup_rpc_url =
            Url::parse("https://base.drpc.org").unwrap_or_else(|_| std::process::abort());
        if let Some(eip155) = &mut config.eip155 {
            eip155.chain_id = 8453;
        }
        config
    }

    fn near_intents_block() -> NearIntentsConfig {
        NearIntentsConfig {
            api_base_url: Url::parse("https://1click.chaindefuser.com")
                .unwrap_or_else(|_| std::process::abort()),
            quote_signing_public_key: Some(
                "ed25519:reYaWhvwu8Jzo3WUM3zhn6VrhuMEF4eADL17qtRVifc".to_owned(),
            ),
            destinations: vec![NearIntentsDestination {
                network: MAINNET.to_owned(),
                asset: NEAR_MAINNET_USDC.to_owned(),
            }],
            slippage_tolerance_bps: SlippageToleranceConfig {
                min: 10,
                max: 300,
                default: 100,
            },
            min_deposit_window_seconds: 60,
            max_deposit_window_seconds: 3600,
            token_grace_seconds: 86_400,
            quotes_per_minute: 10,
            request_timeout_seconds: 10,
            referral: None,
        }
    }

    fn base_mainnet_with(change: impl FnOnce(&mut NearIntentsConfig)) -> ServiceConfig {
        let mut config = valid_base_mainnet_config();
        let mut block = near_intents_block();
        change(&mut block);
        config.near_intents = Some(block);
        config
    }

    #[test]
    fn near_intents_is_accepted_on_base_mainnet_and_off_by_default() {
        assert!(valid_base_mainnet_config().validate().is_ok());
        assert!(valid_base_mainnet_config().near_intents.is_none());
        assert!(base_mainnet_with(|_| {}).validate().is_ok());
        // The quote signature check is recommended, not required.
        assert!(
            base_mainnet_with(|block| block.quote_signing_public_key = None)
                .validate()
                .is_ok()
        );
        assert!(
            base_mainnet_with(|block| block.referral = Some("fastnear-x402".to_owned()))
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn near_intents_is_an_evm_mainnet_origin_feature_only() {
        // NEAR has no upstream transaction-proof binding to be an origin with.
        let mut near = valid_mainnet_config();
        near.near_intents = Some(near_intents_block());
        assert!(near.validate().is_err());
        // 1Click serves mainnet assets only.
        let mut sepolia = valid_base_sepolia_config();
        sepolia.near_intents = Some(near_intents_block());
        assert!(sepolia.validate().is_err());
    }

    #[test]
    fn near_intents_api_url_and_signing_key_are_strict() {
        for url in [
            "http://1click.chaindefuser.com",
            "https://1click.chaindefuser.com/v0",
            "https://user:pass@1click.chaindefuser.com",
            "https://1click.chaindefuser.com/?key=value",
            "https://1click.chaindefuser.com/#fragment",
        ] {
            let Ok(url) = Url::parse(url) else {
                std::process::abort();
            };
            assert!(
                base_mainnet_with(|block| block.api_base_url = url)
                    .validate()
                    .is_err()
            );
        }
        for key in [
            "",
            "reYaWhvwu8Jzo3WUM3zhn6VrhuMEF4eADL17qtRVifc",
            "ed25519:not-base58-0OIl",
            "secp256k1:5ftgm7wYK5gtVqq1kxMGy7gSudkrfYCbpsjL6sH1nwx2oj5NR2JktohjzB6fbEhhRERQpiwJcpwnQjxtoX3GS3cQ",
        ] {
            assert!(
                base_mainnet_with(|block| block.quote_signing_public_key = Some(key.to_owned()))
                    .validate()
                    .is_err(),
                "{key}"
            );
        }
    }

    #[test]
    fn near_intents_destinations_are_exact_canonical_mainnet_rows() {
        let destination = |network: &str, asset: &str| NearIntentsDestination {
            network: network.to_owned(),
            asset: asset.to_owned(),
        };
        for destinations in [
            Vec::new(),
            // The origin itself is not a destination.
            vec![destination("eip155:8453", BASE_MAINNET_USDC)],
            // Testnets and unknown networks have no 1Click assets.
            vec![destination(TESTNET, NEAR_TESTNET_USDC)],
            vec![destination(
                "solana:mainnet",
                "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v",
            )],
            // Only the canonical Circle USDC of the network.
            vec![destination(MAINNET, "usdt.tether-token.near")],
            vec![destination(MAINNET, "*")],
            vec![destination("near:*", NEAR_MAINNET_USDC)],
            vec![
                destination(MAINNET, NEAR_MAINNET_USDC),
                destination(MAINNET, NEAR_MAINNET_USDC),
            ],
        ] {
            assert!(
                base_mainnet_with(|block| block.destinations = destinations)
                    .validate()
                    .is_err()
            );
        }
    }

    #[test]
    fn near_intents_bounds_are_enforced() {
        let slippage = |min, default, max| SlippageToleranceConfig { min, max, default };
        for bounds in [
            slippage(101, 100, 300),
            slippage(10, 301, 300),
            slippage(10, 100, 10_001),
        ] {
            assert!(
                base_mainnet_with(|block| block.slippage_tolerance_bps = bounds)
                    .validate()
                    .is_err()
            );
        }
        assert!(
            base_mainnet_with(|block| block.slippage_tolerance_bps = slippage(0, 0, 0))
                .validate()
                .is_ok()
        );
        for (min, max) in [(59, 3600), (60, 86_401), (3601, 3600)] {
            assert!(
                base_mainnet_with(|block| {
                    block.min_deposit_window_seconds = min;
                    block.max_deposit_window_seconds = max;
                })
                .validate()
                .is_err()
            );
        }
        // The method requires at least 24 hours of grace past the deadline.
        for grace in [0, 86_399, 2_592_001] {
            assert!(
                base_mainnet_with(|block| block.token_grace_seconds = grace)
                    .validate()
                    .is_err()
            );
        }
        assert!(
            base_mainnet_with(|block| block.quotes_per_minute = 0)
                .validate()
                .is_err()
        );
        // Two 1Click calls must fit inside the 60-second settle deadline.
        for timeout in [0, 30, 31] {
            assert!(
                base_mainnet_with(|block| block.request_timeout_seconds = timeout)
                    .validate()
                    .is_err(),
                "{timeout}"
            );
        }
        assert!(
            base_mainnet_with(|block| block.request_timeout_seconds = 29)
                .validate()
                .is_ok()
        );
        for referral in [
            "",
            "has space",
            "x".repeat(58).as_str(),
            "semi;colon",
            "FastNEAR",
            "-bad",
            "bad_",
            "bad.-tag",
        ] {
            assert!(
                base_mainnet_with(|block| block.referral = Some(referral.to_owned()))
                    .validate()
                    .is_err()
            );
        }
    }

    #[test]
    fn near_intents_settings_use_canonical_origin_values() {
        let config = base_mainnet_with(|_| {});
        let Some(Ok(settings)) = config
            .near_intents
            .as_ref()
            .map(|block| block.settings(&config))
        else {
            std::process::abort();
        };
        assert_eq!(settings.network, "eip155:8453");
        // The configured asset may be checksummed; the method binds lowercase.
        assert_eq!(settings.asset, BASE_MAINNET_USDC);
        assert_eq!(settings.minimum_amount, 1000);
        assert_eq!(settings.destinations.len(), 1);
        assert_eq!(settings.destinations[0].network, MAINNET);
        assert_eq!(settings.destinations[0].asset, NEAR_MAINNET_USDC);
        assert_eq!(
            (
                settings.slippage.min,
                settings.slippage.default,
                settings.slippage.max
            ),
            (10, 100, 300)
        );
        assert_eq!(settings.token_grace_seconds, 86_400);
        assert_eq!(settings.quotes_per_minute, 10);
    }

    #[test]
    fn checked_in_near_intents_example_parses_and_validates() {
        let document = include_str!("../../../deploy/config/base-near-intents.json.example")
            // The example carries a placeholder signer address.
            .replace(
                "0xYOUR_SECP256K1_SIGNER_ADDRESS",
                "0x51f2dbe5c2e1f3f0d9a5b6c7e8f9a0b1c2d3e4f5",
            );
        let Ok(config) = serde_json::from_str::<ServiceConfig>(&document) else {
            std::process::abort();
        };
        assert!(config.validate().is_ok());
        let Some(block) = &config.near_intents else {
            std::process::abort();
        };
        assert_eq!(
            block.api_base_url.as_str(),
            "https://1click.chaindefuser.com/"
        );
        // The optional members default when a document omits them.
        let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&document) else {
            std::process::abort();
        };
        for member in [
            "quote_signing_public_key",
            "min_deposit_window_seconds",
            "max_deposit_window_seconds",
            "token_grace_seconds",
            "quotes_per_minute",
            "request_timeout_seconds",
        ] {
            let Some(serde_json::Value::Object(block)) = value.get_mut("near_intents") else {
                std::process::abort();
            };
            block.remove(member);
        }
        let Ok(minimal) = serde_json::from_value::<ServiceConfig>(value.clone()) else {
            std::process::abort();
        };
        assert!(minimal.validate().is_ok());
        let Some(block) = &minimal.near_intents else {
            std::process::abort();
        };
        assert_eq!(block.quote_signing_public_key, None);
        assert_eq!(
            (
                block.min_deposit_window_seconds,
                block.max_deposit_window_seconds
            ),
            (60, 3600)
        );
        assert_eq!(block.token_grace_seconds, 86_400);
        assert_eq!(block.quotes_per_minute, 10);
        assert_eq!(block.request_timeout_seconds, 10);
        // Unknown members are refused, as everywhere in this config.
        value["near_intents"]["app_fees"] = serde_json::json!([]);
        assert!(serde_json::from_value::<ServiceConfig>(value).is_err());
    }

    #[test]
    fn network_environment_maps_known_networks_to_tiers() {
        assert_eq!(network_environment(MAINNET), Some(Environment::Mainnet));
        assert_eq!(network_environment(TESTNET), Some(Environment::Testnet));
        assert_eq!(
            network_environment("eip155:8453"),
            Some(Environment::Mainnet)
        );
        assert_eq!(
            network_environment("eip155:84532"),
            Some(Environment::Testnet)
        );
        // Unknown chains (wrong eip155 id, other namespaces) are not served.
        assert_eq!(network_environment("eip155:1"), None);
        assert_eq!(network_environment("solana:mainnet"), None);
    }

    #[test]
    fn eip155_usdc_asset_is_case_insensitive() {
        let mut lower = valid_base_sepolia_config();
        lower.asset = "0x036cbd53842c5426634e7929541ec2318f3dcf7e".to_owned();
        assert!(lower.validate().is_ok());
    }

    #[test]
    fn rejects_eip155_missing_block_or_mismatched_identity() {
        let mut missing = valid_base_sepolia_config();
        missing.eip155 = None;
        assert!(missing.validate().is_err());

        // Mainnet chain id under a testnet deployment.
        let mut wrong_chain = valid_base_sepolia_config();
        wrong_chain.eip155 = Some(Eip155Config {
            chain_id: 8453,
            required_confirmations: 2,
            gas_limit: 120_000,
            max_fee_per_gas_wei: "1000000000".to_owned(),
        });
        assert!(wrong_chain.validate().is_err());

        let mut wrong_network = valid_base_sepolia_config();
        wrong_network.network = "eip155:8453".to_owned();
        assert!(wrong_network.validate().is_err());

        // Base *mainnet* USDC under a testnet deployment.
        let mut wrong_asset = valid_base_sepolia_config();
        wrong_asset.asset = "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913".to_owned();
        assert!(wrong_asset.validate().is_err());

        let mut near_signer = valid_base_sepolia_config();
        near_signer.relayer_account_id = "relayer.mike.testnet".to_owned();
        assert!(near_signer.validate().is_err());
    }

    #[test]
    fn rejects_eip155_out_of_policy_gas_and_confirmations() {
        let mut stale_inner_gas = valid_base_sepolia_config();
        stale_inner_gas.max_inner_gas = 30_000_000_000_000;
        assert!(stale_inner_gas.validate().is_err());

        let mut zero_confirmations = valid_base_sepolia_config();
        zero_confirmations.eip155 = Some(Eip155Config {
            chain_id: 84532,
            required_confirmations: 0,
            gas_limit: 120_000,
            max_fee_per_gas_wei: "1000000000".to_owned(),
        });
        assert!(zero_confirmations.validate().is_err());

        let mut excessive_confirmations = valid_base_sepolia_config();
        excessive_confirmations
            .eip155
            .as_mut()
            .unwrap_or_else(|| std::process::abort())
            .required_confirmations = 2_147_483_648;
        assert!(excessive_confirmations.validate().is_err());

        let mut tiny_gas = valid_base_sepolia_config();
        tiny_gas.eip155 = Some(Eip155Config {
            chain_id: 84532,
            required_confirmations: 2,
            gas_limit: 5,
            max_fee_per_gas_wei: "1000000000".to_owned(),
        });
        assert!(tiny_gas.validate().is_err());

        let mut uncapped = valid_base_sepolia_config();
        uncapped
            .eip155
            .as_mut()
            .unwrap_or_else(|| std::process::abort())
            .max_fee_per_gas_wei = "0".to_owned();
        assert!(uncapped.validate().is_err());

        let mut under_reserved = valid_base_sepolia_config();
        under_reserved.sponsorship.reservation_yocto_near = "120000000000000".to_owned();
        assert!(under_reserved.validate().is_err());
    }

    #[test]
    fn config_document_without_chain_kind_defaults_to_near() {
        // Host configs predate the chain_kind field; a deploy of this build must
        // still parse them (defaulting to NEAR) or the service fails to start.
        let document = serde_json::json!({
            "environment": "testnet",
            "network": "near:testnet",
            "bind_address": "127.0.0.1:8403",
            "primary_rpc_url": "https://rpc.testnet.fastnear.com",
            "backup_rpc_url": "https://archival-rpc.testnet.fastnear.com",
            "asset": "3e2210e1184b45b64c8a434c0a7e7b23cc04ea7eb7a6c3c32520d03d4afcb8af",
            "asset_symbol": "USDC",
            "minimum_amount": "1000",
            "relayer_account_id": "x402-relayer.mike.testnet",
            "max_inner_gas": 30_000_000_000_000_u64,
            "database_max_connections": 10,
            "request_limits": {
                "body_bytes": 65536,
                "verify_per_minute": 60,
                "settle_per_minute": 10,
                "verify_timeout_seconds": 15,
                "settle_timeout_seconds": 60,
                "max_concurrent_verify": 64
            },
            "sponsorship": {
                "global_daily_yocto_near": "2000000000000000000000000",
                "default_client_daily_yocto_near": "1000000000000000000000000",
                "reservation_yocto_near": "10000000000000000000000",
                "balance_warning_yocto_near": "2000000000000000000000000",
                "balance_hard_stop_yocto_near": "500000000000000000000000"
            },
            "payment_identifier": { "required": false, "min_length": 16, "max_length": 128 }
        });
        let Ok(config) = serde_json::from_value::<ServiceConfig>(document) else {
            std::process::abort();
        };
        assert_eq!(config.chain_kind, ChainKind::Near);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn rejects_network_environment_mismatch() {
        let mut config = valid_mainnet_config();
        config.network = TESTNET.to_owned();
        assert!(config.validate().is_err());
    }

    #[test]
    fn rejects_non_loopback_bind() {
        let mut config = valid_mainnet_config();
        config.bind_address = SocketAddr::from(([0, 0, 0, 0], 8402));
        assert!(config.validate().is_err());
    }

    #[test]
    fn rejects_noncanonical_asset_or_gas() {
        let mut asset = valid_mainnet_config();
        asset.asset = "usdc.near".to_owned();
        assert!(asset.validate().is_err());

        let mut gas = valid_mainnet_config();
        gas.max_inner_gas += 1;
        assert!(gas.validate().is_err());
    }

    #[test]
    fn rejects_unsafe_sponsorship_thresholds() {
        let mut config = valid_mainnet_config();
        config.sponsorship.balance_hard_stop_yocto_near =
            config.sponsorship.balance_warning_yocto_near.clone();
        assert!(config.validate().is_err());

        let mut config = valid_mainnet_config();
        config.sponsorship.reservation_yocto_near = "600000000000000000000000".to_owned();
        assert!(config.validate().is_err());
    }

    #[test]
    fn rejects_same_rpc_host() {
        let mut config = valid_mainnet_config();
        config.backup_rpc_url = Url::parse("https://rpc.mainnet.fastnear.com/backup")
            .unwrap_or_else(|_| std::process::abort());
        assert!(config.validate().is_err());
    }

    #[test]
    fn request_body_limit_is_fixed_at_64_kib() {
        let mut config = valid_mainnet_config();
        config.request_limits.body_bytes = 65_537;
        assert!(config.validate().is_err());
        config.request_limits.body_bytes = 65_535;
        assert!(config.validate().is_err());
        config.request_limits.body_bytes = 65_536;
        assert!(config.validate().is_ok());
    }

    #[test]
    fn payment_identifier_bounds_are_fixed_by_spec() {
        let config = PaymentIdentifierConfig::default();
        assert_eq!(config.min_length, 16);
        assert_eq!(config.max_length, 128);
    }

    #[test]
    fn otlp_endpoint_is_an_https_origin() {
        let valid =
            Url::parse("https://api.honeycomb.io").unwrap_or_else(|_| std::process::abort());
        assert!(validate_otel_endpoint(&valid).is_ok());
        for invalid in [
            "http://api.honeycomb.io",
            "https://api.honeycomb.io/v1/traces",
            "https://api.honeycomb.io?signal=traces",
            "https://user:password@api.honeycomb.io",
        ] {
            let invalid = Url::parse(invalid).unwrap_or_else(|_| std::process::abort());
            assert!(validate_otel_endpoint(&invalid).is_err());
        }
    }

    #[test]
    fn secret_files_require_exactly_one_terminal_line_ending() {
        for accepted in [b"secret\n".as_slice(), b"secret\r\n".as_slice()] {
            let path = private_test_file(accepted);
            assert_eq!(
                read_secret(&path).ok().as_deref().map(String::as_str),
                Some("secret")
            );
            let _remove = std::fs::remove_file(path);
        }
        for rejected in [
            b"secret".as_slice(),
            b"secret\n\n".as_slice(),
            b"secret\r\n\r\n".as_slice(),
            b" secret\n".as_slice(),
            b"secret \n".as_slice(),
            b"sec\tret\n".as_slice(),
        ] {
            let path = private_test_file(rejected);
            assert!(read_secret(&path).is_err());
            let _remove = std::fs::remove_file(path);
        }
    }

    #[test]
    fn systemd_credentials_directory_scopes_the_mode_exception() {
        let root = std::env::temp_dir().join(format!(
            "x402-near-credentials-test-{}",
            uuid::Uuid::new_v4()
        ));
        let creds = root.join("x402-near-facilitator@testnet.service");
        let sibling = root.join("x402-near-facilitator@testnet.service.bak");
        let outside = root.join("outside");
        for directory in [&creds, &sibling, &outside] {
            std::fs::create_dir_all(directory).unwrap_or_else(|_| std::process::abort());
        }
        let inside_key = creds.join("relayer-key");
        let sibling_key = sibling.join("relayer-key");
        let outside_key = outside.join("relayer-key");
        for file in [&inside_key, &sibling_key, &outside_key] {
            std::fs::write(file, b"secret\n").unwrap_or_else(|_| std::process::abort());
        }

        assert!(path_is_within(&creds, &inside_key));
        // An empty $CREDENTIALS_DIRECTORY must never disable the mode check.
        assert!(!path_is_within(Path::new(""), &inside_key));
        // A sibling path that merely shares a name prefix is not inside.
        assert!(!path_is_within(&creds, &sibling_key));
        // Unrelated absolute secrets stay outside the exception.
        assert!(!path_is_within(&creds, &outside_key));
        // A `..` component is resolved before the comparison, so a path that
        // only starts with the credentials directory lexically cannot escape it.
        assert!(!path_is_within(
            &creds,
            &creds.join("..").join("outside").join("relayer-key")
        ));
        // Anything that cannot be resolved fails closed.
        assert!(!path_is_within(&creds, &creds.join("missing-key")));
        assert!(!path_is_within(
            &root.join("missing-directory"),
            &inside_key
        ));

        std::fs::remove_dir_all(&root).unwrap_or_else(|_| std::process::abort());
    }

    fn private_test_file(bytes: &[u8]) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;

        let path =
            std::env::temp_dir().join(format!("x402-near-secret-test-{}", uuid::Uuid::new_v4()));
        std::fs::write(&path, bytes).unwrap_or_else(|_| std::process::abort());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .unwrap_or_else(|_| std::process::abort());
        path
    }
}
