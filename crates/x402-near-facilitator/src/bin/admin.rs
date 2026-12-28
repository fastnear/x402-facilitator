use std::fs::OpenOptions;
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Parser, Subcommand};
use near_crypto::{KeyType, SecretKey};
use near_primitives::types::AccountId;
use uuid::Uuid;
use x402_near_facilitator::auth::{ApiKeyAuthenticator, GeneratedApiKey};
use x402_near_facilitator::bootstrap::build_chain_provider;
use x402_near_facilitator::catalog::Catalog;
use x402_near_facilitator::config::{
    Environment, SecretFiles, ServiceConfig, is_evm_address, network_environment, read_secret,
};
use x402_near_facilitator::leadership::{LeadershipHandle, ReadinessState};
use x402_near_facilitator::near_intents::engine::DestinationRoute;
use x402_near_facilitator::near_intents::oneclick::asset_id;
use x402_near_facilitator::near_intents::token::TokenKey;
use x402_near_facilitator::service::{AppState, reconcile};
use x402_near_facilitator::store::{ApiClient, PgStore};
use x402_near_facilitator::telemetry::TelemetryGuard;

#[derive(Debug, Parser)]
#[command(
    name = "x402-near-admin",
    version,
    about = "Offline administration for the NEAR and Base x402 facilitator"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Apply forward-only `PostgreSQL` migrations.
    Migrate(DatabaseArgs),
    /// Manage API clients and their exact policy.
    Client {
        #[command(subcommand)]
        command: ClientCommand,
    },
    /// Reconcile the journal while holding service leadership.
    Reconcile {
        #[arg(long)]
        config: PathBuf,
    },
    /// Generate service keys without printing private material.
    Key {
        #[command(subcommand)]
        command: KeyCommand,
    },
}

#[derive(Debug, Args)]
struct DatabaseArgs {
    #[arg(long)]
    database_url_file: PathBuf,
}

#[derive(Debug, Subcommand)]
enum ClientCommand {
    /// Create an active client and print its API key exactly once.
    Create {
        #[command(flatten)]
        database: DatabaseArgs,
        #[arg(long)]
        pepper_file: PathBuf,
        #[arg(long, value_enum)]
        environment: Environment,
        #[arg(long)]
        name: String,
        #[arg(long, default_value_t = 60)]
        verify_rate_per_minute: u32,
        #[arg(long, default_value_t = 10)]
        settle_rate_per_minute: u32,
        #[arg(long)]
        daily_yocto_near: Option<String>,
    },
    /// Atomically revoke old keys and print one replacement key.
    Rotate {
        #[command(flatten)]
        database: DatabaseArgs,
        #[arg(long)]
        pepper_file: PathBuf,
        #[arg(long)]
        client_id: Uuid,
    },
    /// Immediately revoke a client and all its keys.
    Revoke {
        #[command(flatten)]
        database: DatabaseArgs,
        #[arg(long)]
        client_id: Uuid,
    },
    /// Add one exact network/asset/payee allowlist row.
    AllowPayee {
        #[command(flatten)]
        database: DatabaseArgs,
        #[arg(long)]
        client_id: Uuid,
        #[arg(long)]
        network: String,
        #[arg(long)]
        asset: String,
        #[arg(long)]
        pay_to: String,
    },
    /// Add one exact near-intents destination row: the origin asset a payer
    /// pays, and the destination asset and recipient the merchant receives.
    AllowNearIntentsDestination {
        #[command(flatten)]
        database: DatabaseArgs,
        #[arg(long)]
        client_id: Uuid,
        /// The origin network of the instance that serves the method.
        #[arg(long)]
        network: String,
        /// The origin asset: that network's canonical Circle USDC.
        #[arg(long)]
        asset: String,
        #[arg(long)]
        destination_network: String,
        /// The destination asset: that network's canonical Circle USDC.
        #[arg(long)]
        destination_asset: String,
        /// The merchant account that receives the destination asset.
        #[arg(long)]
        recipient: String,
    },
    /// Replace the client's UTC daily sponsorship cap.
    SetBudget {
        #[command(flatten)]
        database: DatabaseArgs,
        #[arg(long)]
        client_id: Uuid,
        #[arg(long)]
        daily_yocto_near: String,
    },
}

// The variant names are the operator-facing subcommand names, and every key
// subcommand generates one.
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Subcommand)]
enum KeyCommand {
    /// Write a new ED25519 secret to a mode-0600, create-new file.
    GenerateRelayer {
        #[arg(long)]
        output: PathBuf,
    },
    /// Write a new secp256k1 EVM signer to a mode-0600, create-new file; print
    /// only its 0x address (put that in the eip155 config's `relayer_account_id`).
    GenerateEvmRelayer {
        #[arg(long)]
        output: PathBuf,
    },
    /// Write a new near-intents operation-token HMAC key to a mode-0600,
    /// create-new file; print only its key id. Every rotation needs a key id
    /// that differs from the key it replaces.
    GenerateNearIntentsTokenKey {
        #[arg(long)]
        output: PathBuf,
        /// 1 to 32 characters of `[A-Za-z0-9_-]`. Public: it prefixes every
        /// token minted with the key.
        #[arg(long)]
        key_id: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Migrate(database) => migrate(&database).await,
        Command::Client { command } => client(command).await,
        Command::Reconcile { config } => reconcile_command(&config).await,
        Command::Key { command } => key(command),
    }
}

async fn migrate(database: &DatabaseArgs) -> Result<()> {
    let store = connect(&database.database_url_file).await?;
    store.migrate().await.context("apply migrations")
}

// Client policy and key mutations share one audited administrative boundary.
#[allow(clippy::too_many_lines)]
async fn client(command: ClientCommand) -> Result<()> {
    match command {
        ClientCommand::Create {
            database,
            pepper_file,
            environment,
            name,
            verify_rate_per_minute,
            settle_rate_per_minute,
            daily_yocto_near,
        } => {
            let store = connect(&database.database_url_file).await?;
            let pepper = read_secret(&pepper_file).context("read HMAC pepper")?;
            let generated = GeneratedApiKey::generate(environment, pepper.as_bytes())
                .context("generate API key")?;
            let (prefix, digest, raw) = generated.into_parts();
            let client = ApiClient {
                id: Uuid::new_v4(),
                name,
                environment: environment_name(environment).to_owned(),
                daily_budget_yocto_near: daily_yocto_near
                    .unwrap_or_else(|| environment.default_client_budget().to_owned()),
                verify_rate_per_minute,
                settle_rate_per_minute,
            };
            validate_decimal(&client.daily_budget_yocto_near)?;
            store
                .create_client(&client, Uuid::new_v4(), &prefix, &digest)
                .await
                .context("create client")?;
            println!("client_id={}", client.id);
            println!("api_key={}", raw.as_str());
            Ok(())
        }
        ClientCommand::Rotate {
            database,
            pepper_file,
            client_id,
        } => {
            let store = connect(&database.database_url_file).await?;
            let environment = parse_environment(
                &store
                    .client_environment(client_id)
                    .await
                    .context("load client environment")?,
            )?;
            let pepper = read_secret(&pepper_file).context("read HMAC pepper")?;
            let generated = GeneratedApiKey::generate(environment, pepper.as_bytes())
                .context("generate API key")?;
            let (prefix, digest, raw) = generated.into_parts();
            store
                .rotate_client_key(client_id, Uuid::new_v4(), &prefix, &digest)
                .await
                .context("rotate client key")?;
            println!("client_id={client_id}");
            println!("api_key={}", raw.as_str());
            Ok(())
        }
        ClientCommand::Revoke {
            database,
            client_id,
        } => {
            let store = connect(&database.database_url_file).await?;
            if !store
                .revoke_client(client_id)
                .await
                .context("revoke client")?
            {
                bail!("active client not found");
            }
            println!("revoked_client_id={client_id}");
            Ok(())
        }
        ClientCommand::AllowPayee {
            database,
            client_id,
            network,
            asset,
            pay_to,
        } => {
            let store = connect(&database.database_url_file).await?;
            let environment = parse_environment(
                &store
                    .client_environment(client_id)
                    .await
                    .context("load client environment")?,
            )?;
            // The payee's network must belong to the client's deployment tier
            // (chain-agnostic): a testnet client accepts near:testnet or
            // eip155:84532, a mainnet client the mainnet networks — never across
            // tiers.
            if network_environment(&network) != Some(environment) {
                bail!(
                    "payee network {network} does not match the client environment tier {}",
                    environment_name(environment)
                );
            }
            validate_exact_policy(&network, &asset, &pay_to)?;
            store
                .allow_payee(client_id, &network, &asset, &pay_to)
                .await
                .context("allow payee")?;
            println!("updated_client_id={client_id}");
            Ok(())
        }
        ClientCommand::AllowNearIntentsDestination {
            database,
            client_id,
            network,
            asset,
            destination_network,
            destination_asset,
            recipient,
        } => {
            let route = DestinationRoute {
                origin_network: &network,
                origin_asset: &asset,
                destination_network: &destination_network,
                destination_asset: &destination_asset,
                recipient: &recipient,
            };
            validate_near_intents_destination(&route)?;
            let store = connect(&database.database_url_file).await?;
            let environment = parse_environment(
                &store
                    .client_environment(client_id)
                    .await
                    .context("load client environment")?,
            )?;
            // Both ends of the route must belong to the client's deployment
            // tier, as a payee's network must.
            for end in [&network, &destination_network] {
                if network_environment(end) != Some(environment) {
                    bail!(
                        "network {end} does not match the client environment tier {}",
                        environment_name(environment)
                    );
                }
            }
            store
                .allow_near_intents_destination(client_id, &route)
                .await
                .context("allow near-intents destination")?;
            println!("updated_client_id={client_id}");
            Ok(())
        }
        ClientCommand::SetBudget {
            database,
            client_id,
            daily_yocto_near,
        } => {
            validate_decimal(&daily_yocto_near)?;
            let store = connect(&database.database_url_file).await?;
            if !store
                .set_client_budget(client_id, &daily_yocto_near)
                .await
                .context("set client budget")?
            {
                bail!("active client not found");
            }
            println!("updated_client_id={client_id}");
            Ok(())
        }
    }
}

fn key(command: KeyCommand) -> Result<()> {
    match command {
        KeyCommand::GenerateRelayer { output } => {
            let secret = SecretKey::from_random(KeyType::ED25519);
            let public = secret.public_key();
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&output)
                .with_context(|| format!("create {}", output.display()))?;
            writeln!(file, "{secret}").context("write relayer credential")?;
            file.sync_all().context("sync relayer credential")?;
            println!("{public}");
            Ok(())
        }
        KeyCommand::GenerateEvmRelayer { output } => {
            // The secp256k1 key is generated, written mode-0600, and dropped
            // inside the provider crate; only the 0x address is returned here.
            let address = x402_chain_eip155_provider::provider::generate_signer_key_file(&output)
                .with_context(|| format!("create {}", output.display()))?;
            println!("{address}");
            Ok(())
        }
        KeyCommand::GenerateNearIntentsTokenKey { output, key_id } => {
            let material =
                TokenKey::generate_material(&key_id).context("generate operation-token key")?;
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&output)
                .with_context(|| format!("create {}", output.display()))?;
            writeln!(file, "{}", material.as_str()).context("write operation-token key")?;
            file.sync_all().context("sync operation-token key")?;
            println!("key_id={key_id}");
            Ok(())
        }
    }
}

// One ordered construction sequence (shared `build_chain_provider`, then
// leadership + reconcile), mirroring the service binary's startup.
async fn reconcile_command(config_path: &Path) -> Result<()> {
    let mut config = ServiceConfig::load(config_path).context("load service config")?;
    let secrets = SecretFiles::from_environment()
        .context("locate credentials")?
        .load()
        .context("load credentials")?;
    config
        .apply_rpc_url_overrides(
            secrets.primary_rpc_url.as_ref().map(|value| value.as_str()),
            secrets.backup_rpc_url.as_ref().map(|value| value.as_str()),
        )
        .context("apply protected RPC configuration")?;
    let telemetry =
        TelemetryGuard::initialize(config.environment, None).context("initialize telemetry")?;
    let store = PgStore::connect(
        secrets.database_url.as_str(),
        config.database_max_connections,
    )
    .await
    .context("connect application database")?;
    let auth = ApiKeyAuthenticator::new(
        store.clone(),
        config.environment,
        secrets.api_key_pepper.as_bytes(),
    )
    .context("initialize authentication")?;
    // Build the settlement provider exactly as the service binary does, so
    // recovery runs against the same chain wiring the running service uses.
    let (facilitator, provider) = build_chain_provider(&config, secrets.relayer_key.as_str())
        .await
        .context("construct settlement provider")?;
    let readiness = ReadinessState::default();
    let state = AppState::new(
        config.clone(),
        store,
        auth,
        facilitator,
        provider,
        readiness.clone(),
        Catalog::empty(),
        telemetry.metrics(),
    );
    state.refresh_chain_readiness().await;
    let leadership = LeadershipHandle::spawn(
        secrets.database_direct_url,
        &config.network,
        readiness.clone(),
    );
    let acquired = tokio::time::timeout(Duration::from_secs(10), async {
        while !readiness.snapshot().leadership {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .is_ok();
    if !acquired {
        leadership.shutdown().await;
        bail!("another service instance holds settlement leadership");
    }
    reconcile(&state).await.context("reconcile journal")?;
    leadership.shutdown().await;
    println!("reconciliation=complete");
    Ok(())
}

async fn connect(database_url_file: &Path) -> Result<PgStore> {
    let database_url = read_secret(database_url_file).context("read database URL")?;
    PgStore::connect(database_url.as_str(), 2)
        .await
        .context("connect database")
}

fn validate_decimal(value: &str) -> Result<()> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        bail!("value must be an unsigned base-10 integer");
    }
    Ok(())
}

fn validate_exact_policy(network: &str, asset: &str, pay_to: &str) -> Result<()> {
    match network {
        "near:mainnet" | "near:testnet" => {
            AccountId::from_str(asset).context("parse asset account")?;
            AccountId::from_str(pay_to).context("parse payee account")?;
        }
        "eip155:8453" | "eip155:84532" => {
            if !is_evm_address(asset) {
                bail!("asset must be a 0x EVM address for {network}");
            }
            if !is_evm_address(pay_to) {
                bail!("pay_to must be a 0x EVM address for {network}");
            }
        }
        _ => bail!("network must be a supported near or eip155 network"),
    }
    Ok(())
}

/// A near-intents destination row must name assets this build can actually
/// route: an EVM origin (upstream binds `transaction-proof` to EVM networks
/// only) and, on both ends, a network's canonical Circle USDC as pinned from
/// the 1Click token list. There is no wildcard value.
fn validate_near_intents_destination(route: &DestinationRoute<'_>) -> Result<()> {
    if !route.origin_network.starts_with("eip155:") {
        bail!("the origin network must be an eip155 network");
    }
    if route.origin_network == route.destination_network {
        bail!("the destination network must differ from the origin network");
    }
    if !is_evm_address(route.origin_asset)
        || asset_id(
            route.origin_network,
            &route.origin_asset.to_ascii_lowercase(),
        )
        .is_none()
    {
        bail!(
            "asset must be the canonical Circle USDC address of {}",
            route.origin_network
        );
    }
    let destination_is_evm = route.destination_network.starts_with("eip155:");
    if !destination_is_evm && !route.destination_network.starts_with("near:") {
        bail!("the destination network must be a supported near or eip155 network");
    }
    let destination_asset = if destination_is_evm {
        route.destination_asset.to_ascii_lowercase()
    } else {
        route.destination_asset.to_owned()
    };
    if asset_id(route.destination_network, &destination_asset).is_none() {
        bail!(
            "destination_asset must be the canonical Circle USDC of a destination network \
             this build routes to"
        );
    }
    if destination_is_evm {
        if !is_evm_address(route.recipient) {
            bail!(
                "recipient must be a 0x EVM address for {}",
                route.destination_network
            );
        }
    } else {
        AccountId::from_str(route.recipient).context("parse recipient account")?;
    }
    Ok(())
}

const fn environment_name(environment: Environment) -> &'static str {
    match environment {
        Environment::Mainnet => "mainnet",
        Environment::Testnet => "testnet",
    }
}

fn parse_environment(value: &str) -> Result<Environment> {
    match value {
        "mainnet" => Ok(Environment::Mainnet),
        "testnet" => Ok(Environment::Testnet),
        _ => Err(anyhow!("invalid client environment")),
    }
}
