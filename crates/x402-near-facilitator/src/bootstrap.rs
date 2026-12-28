//! Shared startup construction for the service and admin binaries.
//!
//! The service (`main.rs`) and the admin `reconcile` command build the same
//! settlement provider from the same validated config and relayer key, in the
//! same chain-branched way. Keeping that one ordered sequence here means the
//! two binaries cannot drift: a change to how a chain is wired — a new
//! readiness guard, a different signer parse — lands in exactly one place.
//!
//! The optional `near-intents` delivery method is assembled here too, from
//! its validated config block and its own credentials.

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use near_crypto::{InMemorySigner, SecretKey};
use near_primitives::types::AccountId;
use x402_chain_eip155_provider::provider::EvmChainProvider;
use x402_chain_near::{JsonRpcNearRpc, NearChainProvider, NearNetwork, NearRpc, V2NearExact};
use x402_facilitator_local::FacilitatorLocal;
use x402_types::chain::{ChainIdPattern, ChainProviderOps, ChainRegistry};
use x402_types::scheme::{SchemeBlueprints, SchemeConfig, SchemeRegistry};

use crate::chain::ChainProvider;
use crate::config::{ChainKind, Environment, RuntimeSecrets, ServiceConfig};
use crate::near_intents::engine::NearIntents;
use crate::near_intents::oneclick::OneClickClient;
use crate::near_intents::token::{TokenKey, TokenKeys};

/// Build the settlement provider and, for NEAR only, the registered
/// `FacilitatorLocal`, from a validated config and the relayer service key.
///
/// The chain family has already been accepted by [`ServiceConfig`] validation,
/// so this only performs construction. NEAR uses an ed25519 delegate signer
/// plus the registered `V2NearExact` facilitator; EVM uses a secp256k1 signer
/// and serves `/verify` directly through the neutral provider — the upstream
/// `V2Eip155Exact` blueprint is generic over `&P` and cannot be registered
/// through this assembly, so eip155 returns no facilitator.
///
/// Returns `(Some(facilitator), ChainProvider::Near(..))` for NEAR and
/// `(None, ChainProvider::Evm(..))` for eip155.
pub async fn build_chain_provider(
    config: &ServiceConfig,
    relayer_key: &str,
) -> Result<(Option<FacilitatorLocal<SchemeRegistry>>, ChainProvider)> {
    match config.chain_kind {
        ChainKind::Near => {
            let relayer_account =
                AccountId::from_str(&config.relayer_account_id).context("parse relayer account")?;
            let secret_key =
                SecretKey::from_str(relayer_key).context("parse relayer service key")?;
            let signer = InMemorySigner::from_secret_key(relayer_account, secret_key);
            let primary: Arc<JsonRpcNearRpc> =
                Arc::new(JsonRpcNearRpc::connect(config.primary_rpc_url.as_str()));
            let backup: Arc<JsonRpcNearRpc> =
                Arc::new(JsonRpcNearRpc::connect(config.backup_rpc_url.as_str()));
            let network = match config.environment {
                Environment::Mainnet => NearNetwork::Mainnet,
                Environment::Testnet => NearNetwork::Testnet,
            };
            let provider = NearChainProvider::new(
                network,
                Arc::clone(&primary) as Arc<dyn NearRpc>,
                Arc::new(signer),
            )
            .with_backup_rpc(Arc::clone(&backup) as Arc<dyn NearRpc>);
            let facilitator = build_facilitator(provider.clone());
            Ok((Some(facilitator), ChainProvider::Near(provider)))
        }
        ChainKind::Eip155 => {
            // The eip155 block and 0x asset are validated at load; the secp256k1
            // key is a mode-0600 credential parsed inside the provider and never
            // logged.
            let eip155 = config
                .eip155
                .as_ref()
                .context("eip155 configuration block missing after validation")?;
            let rpc_urls = [
                config.primary_rpc_url.clone(),
                config.backup_rpc_url.clone(),
            ];
            let max_fee_per_gas = eip155
                .max_fee_per_gas_wei
                .parse::<u128>()
                .context("parse validated EVM max fee per gas")?;
            let provider = EvmChainProvider::connect_from_config(
                eip155.chain_id,
                &rpc_urls,
                relayer_key,
                &config.asset,
                eip155.required_confirmations,
                eip155.gas_limit,
                max_fee_per_gas,
            )
            .await
            .context("connect EVM settlement provider")?;
            // The signer address is derived from the key file, but the
            // relayer-policy lookups key on config.relayer_account_id. A mismatch
            // would fail readiness silently, so fail fast instead.
            let signer_address = provider.signer_address().to_string();
            ensure!(
                signer_identity_matches(&config.relayer_account_id, &signer_address),
                "config relayer_account_id {} does not match the EVM signer address {} \
                 derived from the key file",
                config.relayer_account_id,
                signer_address
            );
            Ok((None, ChainProvider::Evm(Box::new(provider))))
        }
    }
}

/// Build the `near-intents` delivery method from its validated config block
/// and credentials. Returns `None` when the method is not configured, which
/// leaves it off and unadvertised.
///
/// The credentials are the 1Click partner API key and the operation-token
/// HMAC key (plus, during a rotation, the key it replaced, kept verify-only).
/// Errors name the credential that is missing or malformed and never include
/// any of its content.
///
/// # Errors
///
/// Returns an error when the method is configured but a required credential
/// is absent or malformed, or when the HTTP client cannot be built.
pub fn build_near_intents(
    config: &ServiceConfig,
    secrets: &RuntimeSecrets,
) -> Result<Option<NearIntents>> {
    let Some(block) = &config.near_intents else {
        if secrets.near_intents_api_key.is_some()
            || secrets.near_intents_token_key.is_some()
            || secrets.near_intents_previous_token_key.is_some()
        {
            tracing::warn!(
                "NEAR Intents credential files are provisioned, but the configuration has no \
                 near_intents block; the method stays disabled"
            );
        }
        return Ok(None);
    };
    let api_key = secrets
        .near_intents_api_key
        .as_ref()
        .context("NEAR_INTENTS_API_KEY_FILE is required when near_intents is configured")?;
    let token_key = secrets
        .near_intents_token_key
        .as_ref()
        .context("NEAR_INTENTS_TOKEN_KEY_FILE is required when near_intents is configured")?;
    let current = TokenKey::parse(token_key).context("parse NEAR_INTENTS_TOKEN_KEY_FILE")?;
    let previous = secrets
        .near_intents_previous_token_key
        .as_ref()
        .map(|material| TokenKey::parse(material))
        .transpose()
        .context("parse NEAR_INTENTS_PREVIOUS_TOKEN_KEY_FILE")?;
    let keys = TokenKeys::new(current, previous).context("load the operation-token keys")?;
    let quote_signer = block
        .quote_signing_public_key
        .as_deref()
        .map(str::parse::<near_crypto::PublicKey>)
        .transpose()
        .map_err(|_| anyhow!("near_intents.quote_signing_public_key is not a public key"))?;
    let oneclick = OneClickClient::new(
        block.api_base_url.clone(),
        api_key,
        Duration::from_secs(block.request_timeout_seconds),
        quote_signer,
    )
    .map_err(|_| anyhow!("NEAR_INTENTS_API_KEY_FILE is not usable as an HTTP credential"))?;
    let settings = block
        .settings(config)
        .context("derive near_intents settings")?;
    Ok(Some(NearIntents::new(settings, keys, oneclick)))
}

fn build_facilitator(provider: NearChainProvider) -> FacilitatorLocal<SchemeRegistry> {
    let chain_id = provider.chain_id();
    let mut providers = HashMap::new();
    providers.insert(chain_id.clone(), provider);
    let chains = ChainRegistry::new(providers);
    let blueprints = SchemeBlueprints::new().and_register(V2NearExact);
    let schemes = vec![SchemeConfig {
        enabled: true,
        id: "v2-near-exact".to_owned(),
        chains: ChainIdPattern::exact(chain_id.namespace, chain_id.reference),
        config: None,
    }];
    FacilitatorLocal::new(SchemeRegistry::build(chains, blueprints, &schemes))
}

fn signer_identity_matches(configured: &str, derived: &str) -> bool {
    configured.eq_ignore_ascii_case(derived)
}

#[cfg(test)]
mod tests {
    use zeroize::Zeroizing;

    use super::{build_near_intents, signer_identity_matches};
    use crate::config::{RuntimeSecrets, ServiceConfig};

    const TOKEN_KEY: &str = "k2:101112131415161718191a1b1c1d1e1f202122232425262728292a2b2c2d2e2f";
    const PREVIOUS_TOKEN_KEY: &str =
        "k1:000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

    fn near_intents_config() -> ServiceConfig {
        let document = include_str!("../../../deploy/config/base-near-intents.json.example")
            .replace(
                "0xYOUR_SECP256K1_SIGNER_ADDRESS",
                "0x51f2dbe5c2e1f3f0d9a5b6c7e8f9a0b1c2d3e4f5",
            );
        let Ok(config) = serde_json::from_str::<ServiceConfig>(&document) else {
            std::process::abort();
        };
        if config.validate().is_err() {
            std::process::abort();
        }
        config
    }

    fn secrets(
        api_key: Option<&str>,
        token_key: Option<&str>,
        previous_token_key: Option<&str>,
    ) -> RuntimeSecrets {
        let secret = |value: &str| Zeroizing::new(value.to_owned());
        RuntimeSecrets {
            database_url: secret(""),
            database_direct_url: secret(""),
            relayer_key: secret(""),
            api_key_pepper: secret(""),
            primary_rpc_url: None,
            backup_rpc_url: None,
            near_intents_api_key: api_key.map(secret),
            near_intents_token_key: token_key.map(secret),
            near_intents_previous_token_key: previous_token_key.map(secret),
        }
    }

    #[test]
    fn near_intents_is_built_only_from_a_config_block_and_its_credentials() {
        let config = near_intents_config();
        let Ok(Some(engine)) = build_near_intents(
            &config,
            &secrets(
                Some("partner-key"),
                Some(TOKEN_KEY),
                Some(PREVIOUS_TOKEN_KEY),
            ),
        ) else {
            std::process::abort();
        };
        assert_eq!(engine.settings().network, "eip155:8453");
        assert_eq!(
            engine.settings().asset,
            "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913"
        );
        assert_eq!(
            engine.supported_extra(),
            serde_json::json!({
                "transaction-proof": { "bindingModes": ["instrument"] },
                "near-intents": {
                    "slippageTolerance": { "min": 10, "max": 300, "default": 100 },
                },
            })
        );
        // A rotation's previous key is optional.
        assert!(matches!(
            build_near_intents(
                &config,
                &secrets(Some("partner-key"), Some(TOKEN_KEY), None)
            ),
            Ok(Some(_))
        ));

        // Without the block the method stays off, whatever is provisioned.
        let mut disabled = near_intents_config();
        disabled.near_intents = None;
        assert!(matches!(
            build_near_intents(&disabled, &secrets(None, None, None)),
            Ok(None)
        ));
        assert!(matches!(
            build_near_intents(
                &disabled,
                &secrets(Some("partner-key"), Some(TOKEN_KEY), None)
            ),
            Ok(None)
        ));
    }

    #[test]
    fn near_intents_credential_errors_name_the_file_and_never_its_content() {
        let config = near_intents_config();
        let malformed_key = "k2:not-hexadecimal-secret-material";
        for (provisioned, expected) in [
            (
                secrets(None, Some(TOKEN_KEY), None),
                "NEAR_INTENTS_API_KEY_FILE",
            ),
            (
                secrets(Some("partner-key"), None, None),
                "NEAR_INTENTS_TOKEN_KEY_FILE",
            ),
            (
                secrets(Some("partner-key"), Some(malformed_key), None),
                "NEAR_INTENTS_TOKEN_KEY_FILE",
            ),
            (
                secrets(Some("partner-key"), Some(TOKEN_KEY), Some(malformed_key)),
                "NEAR_INTENTS_PREVIOUS_TOKEN_KEY_FILE",
            ),
            // Two keys with one id could not tell their tokens apart.
            (
                secrets(Some("partner-key"), Some(TOKEN_KEY), Some(TOKEN_KEY)),
                "operation-token keys",
            ),
            // A value that cannot be an HTTP header is not a usable API key.
            (
                secrets(Some("partner\u{7f}key"), Some(TOKEN_KEY), None),
                "NEAR_INTENTS_API_KEY_FILE",
            ),
        ] {
            let Err(error) = build_near_intents(&config, &provisioned) else {
                std::process::abort();
            };
            let message = format!("{error:#}");
            assert!(message.contains(expected), "{message}");
            for secret in [
                "partner-key",
                "partner\u{7f}key",
                malformed_key,
                TOKEN_KEY,
                "101112131415161718191a1b1c1d1e1f",
            ] {
                assert!(!message.contains(secret), "{message}");
            }
        }
    }

    #[test]
    fn evm_signer_identity_accepts_checksum_case_only() {
        assert!(signer_identity_matches(
            "0x51F2DbE5C2e1F3F0D9A5B6c7E8F9A0B1c2D3e4F5",
            "0x51f2dbe5c2e1f3f0d9a5b6c7e8f9a0b1c2d3e4f5",
        ));
        assert!(!signer_identity_matches(
            "0x51f2dbe5c2e1f3f0d9a5b6c7e8f9a0b1c2d3e4f5",
            "0x61f2dbe5c2e1f3f0d9a5b6c7e8f9a0b1c2d3e4f5",
        ));
    }
}
