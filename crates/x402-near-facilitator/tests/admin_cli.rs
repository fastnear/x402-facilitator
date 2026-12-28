#![cfg(unix)]

use std::error::Error;
use std::ffi::OsString;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::PathBuf;
use std::process::{Command, Output};
use std::str::FromStr;

use near_crypto::SecretKey;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{PgPool, Row};
use url::Url;
use uuid::Uuid;
use x402_near_facilitator::auth::digest_api_key;
use x402_near_facilitator::config::read_secret;
use x402_near_facilitator::near_intents::token::TokenKey;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

const TEST_ASSET: &str = "usdc.admin-tests.testnet";
const TEST_PAYEE: &str = "merchant.admin-tests.testnet";

#[derive(Debug)]
struct TestDirectory {
    path: PathBuf,
}

impl TestDirectory {
    fn new(label: &str) -> TestResult<Self> {
        let path = std::env::temp_dir().join(format!(
            "x402-near-admin-{label}-{}",
            Uuid::new_v4().simple()
        ));
        DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self { path })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    fn write_secret(&self, name: &str, value: &str) -> TestResult<PathBuf> {
        let path = self.path(name);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        writeln!(file, "{value}")?;
        file.sync_all()?;
        Ok(path)
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[derive(Debug)]
struct TestDatabase {
    admin: PgPool,
    scoped: PgPool,
    schema: String,
    directory: TestDirectory,
    database_url_file: PathBuf,
    pepper_file: PathBuf,
    pepper: String,
}

impl TestDatabase {
    async fn new() -> TestResult<Option<Self>> {
        let Some(database_url) = loopback_database_url()? else {
            eprintln!(
                "skipping admin CLI PostgreSQL integration test: \
                 X402_FACILITATOR_TEST_DATABASE_URL is unset or not loopback"
            );
            return Ok(None);
        };

        let admin = PgPoolOptions::new()
            .max_connections(2)
            .connect(&database_url)
            .await?;
        let schema = format!("x402_admin_{}", Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE SCHEMA {schema}"))
            .execute(&admin)
            .await?;

        let options =
            PgConnectOptions::from_str(&database_url)?.options([("search_path", schema.as_str())]);
        let scoped = PgPoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await?;

        let directory = TestDirectory::new("postgres")?;
        let mut command_url = Url::parse(&database_url)?;
        command_url
            .query_pairs_mut()
            .append_pair("options", &format!("-csearch_path={schema}"));
        let database_url_file = directory.write_secret("database-url", command_url.as_str())?;
        let pepper = "42".repeat(32);
        let pepper_file = directory.write_secret("pepper", &pepper)?;

        Ok(Some(Self {
            admin,
            scoped,
            schema,
            directory,
            database_url_file,
            pepper_file,
            pepper,
        }))
    }

    async fn cleanup(self) -> TestResult {
        self.scoped.close().await;
        sqlx::query(&format!("DROP SCHEMA {} CASCADE", self.schema))
            .execute(&self.admin)
            .await?;
        self.admin.close().await;
        Ok(())
    }

    fn args(&self, command: &[&str]) -> Vec<OsString> {
        let mut args = command
            .iter()
            .map(|value| OsString::from(*value))
            .collect::<Vec<_>>();
        args.extend([
            OsString::from("--database-url-file"),
            self.database_url_file.as_os_str().to_owned(),
        ]);
        args
    }
}

fn loopback_database_url() -> TestResult<Option<String>> {
    let Ok(raw) = std::env::var("X402_FACILITATOR_TEST_DATABASE_URL") else {
        return Ok(None);
    };
    let url = Url::parse(&raw)?;
    if !matches!(url.scheme(), "postgres" | "postgresql") {
        return Ok(None);
    }
    let is_loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "::1"));
    Ok(is_loopback.then_some(raw))
}

fn run_admin(args: impl IntoIterator<Item = OsString>) -> TestResult<Output> {
    Ok(Command::new(env!("CARGO_BIN_EXE_x402-near-admin"))
        .args(args)
        .output()?)
}

fn require_success(output: &Output) -> TestResult {
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "admin command exited unsuccessfully: {}",
            output.status
        ))
        .into())
    }
}

fn require_failure(output: &Output) -> TestResult {
    if output.status.success() {
        Err(io::Error::other("admin command unexpectedly succeeded").into())
    } else {
        Ok(())
    }
}

fn stdout(output: &Output) -> TestResult<String> {
    Ok(String::from_utf8(output.stdout.clone())?)
}

fn stderr(output: &Output) -> TestResult<String> {
    Ok(String::from_utf8(output.stderr.clone())?)
}

fn output_field<'a>(output: &'a str, field: &str) -> TestResult<&'a str> {
    output
        .lines()
        .find_map(|line| line.strip_prefix(field))
        .ok_or_else(|| io::Error::other(format!("missing {field} output")).into())
}

fn validate_api_key(raw: &str, expected_label: &str) -> TestResult<String> {
    let (prefix, secret) = raw
        .split_once('.')
        .ok_or_else(|| io::Error::other("API key has no separator"))?;
    let expected_prefix = format!("x402_{expected_label}_");
    let public_id = prefix
        .strip_prefix(&expected_prefix)
        .ok_or_else(|| io::Error::other("API key has the wrong environment prefix"))?;
    if public_id.len() != 24
        || secret.len() != 64
        || !public_id.bytes().all(|byte| byte.is_ascii_hexdigit())
        || !secret.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(io::Error::other("API key has an invalid shape").into());
    }
    Ok(prefix.to_owned())
}

#[test]
fn generate_relayer_is_create_new_mode_0600_and_never_prints_private_material() -> TestResult {
    let directory = TestDirectory::new("key")?;
    let key_path = directory.path("relayer-key");
    let first = run_admin([
        OsString::from("key"),
        OsString::from("generate-relayer"),
        OsString::from("--output"),
        key_path.as_os_str().to_owned(),
    ])?;
    require_success(&first)?;

    let secret_text = fs::read_to_string(&key_path)?;
    let secret = SecretKey::from_str(secret_text.trim())?;
    let public_key = secret.public_key().to_string();
    let first_stdout = stdout(&first)?;
    let first_stderr = stderr(&first)?;
    assert_eq!(first_stdout.trim(), public_key);
    assert!(!first_stdout.contains(secret_text.trim()));
    assert!(!first_stderr.contains(secret_text.trim()));
    assert_eq!(fs::metadata(&key_path)?.permissions().mode() & 0o777, 0o600);

    let before = fs::read(&key_path)?;
    let second = run_admin([
        OsString::from("key"),
        OsString::from("generate-relayer"),
        OsString::from("--output"),
        key_path.as_os_str().to_owned(),
    ])?;
    require_failure(&second)?;
    assert_eq!(second.stdout, b"");
    assert_eq!(fs::read(&key_path)?, before);
    Ok(())
}

#[test]
fn generate_near_intents_token_key_is_create_new_mode_0600_and_prints_only_its_key_id() -> TestResult
{
    let directory = TestDirectory::new("token-key")?;
    let key_path = directory.path("near-intents-token-key");
    let generate = |key_id: &str, path: &PathBuf| {
        run_admin([
            OsString::from("key"),
            OsString::from("generate-near-intents-token-key"),
            OsString::from("--output"),
            path.as_os_str().to_owned(),
            OsString::from("--key-id"),
            OsString::from(key_id),
        ])
    };
    let first = generate("k2026-12", &key_path)?;
    require_success(&first)?;

    // The file is exactly what the service loads: `<keyId>:<64 hex>` and one
    // line ending, private to its owner.
    let material = fs::read_to_string(&key_path)?;
    let secret_hex = material
        .strip_prefix("k2026-12:")
        .and_then(|rest| rest.strip_suffix('\n'))
        .ok_or_else(|| io::Error::other("token key file has an unexpected shape"))?;
    assert_eq!(secret_hex.len(), 64);
    assert!(secret_hex.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_eq!(fs::metadata(&key_path)?.permissions().mode() & 0o777, 0o600);
    let loaded = read_secret(&key_path)?;
    assert_eq!(TokenKey::parse(loaded.as_str())?.id(), "k2026-12");

    // Only the public key id is printed.
    let first_stdout = stdout(&first)?;
    assert_eq!(first_stdout, "key_id=k2026-12\n");
    assert!(!first_stdout.contains(secret_hex));
    assert!(!stderr(&first)?.contains(secret_hex));

    // An existing key file is never overwritten.
    let before = fs::read(&key_path)?;
    let second = generate("k2027-01", &key_path)?;
    require_failure(&second)?;
    assert_eq!(second.stdout, b"");
    assert_eq!(fs::read(&key_path)?, before);

    // Two keys are never equal, and an unusable key id writes nothing.
    let other_path = directory.path("near-intents-token-key-next");
    require_success(&generate("k2027-01", &other_path)?)?;
    let other = fs::read_to_string(&other_path)?;
    assert_ne!(
        other.strip_prefix("k2027-01:"),
        material.strip_prefix("k2026-12:")
    );
    let too_long = "k".repeat(33);
    for key_id in ["", "has space", "colon:id", "dot.id", too_long.as_str()] {
        let rejected_path = directory.path("rejected-token-key");
        let rejected = generate(key_id, &rejected_path)?;
        require_failure(&rejected)?;
        assert_eq!(rejected.stdout, b"");
        assert!(!rejected_path.exists());
    }
    Ok(())
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn admin_cli_allows_only_exact_routable_near_intents_destinations() -> TestResult {
    const BASE_USDC: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
    const NEAR_USDC: &str = "17208628f84f5d6ad33f0da3bbbeb27ffcb398eac501a31bd6ad2011e36133a1";

    let Some(database) = TestDatabase::new().await? else {
        return Ok(());
    };
    require_success(&run_admin(database.args(&["migrate"]))?)?;

    let create = |environment: &str| {
        let mut args = database.args(&["client", "create"]);
        args.extend([
            OsString::from("--pepper-file"),
            database.pepper_file.as_os_str().to_owned(),
            OsString::from("--environment"),
            OsString::from(environment),
            OsString::from("--name"),
            OsString::from(format!("near-intents-{environment}")),
        ]);
        run_admin(args)
    };
    let mainnet = create("mainnet")?;
    require_success(&mainnet)?;
    let mainnet_stdout = stdout(&mainnet)?;
    let client_id = Uuid::parse_str(output_field(&mainnet_stdout, "client_id=")?)?;
    let testnet = create("testnet")?;
    require_success(&testnet)?;
    let testnet_stdout = stdout(&testnet)?;
    let testnet_client_id = Uuid::parse_str(output_field(&testnet_stdout, "client_id=")?)?;

    let allow = |client: Uuid, route: [&str; 5]| {
        let [
            network,
            asset,
            destination_network,
            destination_asset,
            recipient,
        ] = route;
        let mut args = database.args(&["client", "allow-near-intents-destination"]);
        args.extend([
            OsString::from("--client-id"),
            OsString::from(client.to_string()),
            OsString::from("--network"),
            OsString::from(network),
            OsString::from("--asset"),
            OsString::from(asset),
            OsString::from("--destination-network"),
            OsString::from(destination_network),
            OsString::from("--destination-asset"),
            OsString::from(destination_asset),
            OsString::from("--recipient"),
            OsString::from(recipient),
        ]);
        run_admin(args)
    };
    let route = [
        "eip155:8453",
        BASE_USDC,
        "near:mainnet",
        NEAR_USDC,
        "merchant.near",
    ];

    for rejected in [
        // The origin must be an EVM network and its canonical Circle USDC.
        [
            "near:mainnet",
            NEAR_USDC,
            "eip155:8453",
            BASE_USDC,
            "merchant.near",
        ],
        [
            "eip155:84532",
            "0x036CbD53842c5426634e7929541eC2318f3dCF7e",
            "near:mainnet",
            NEAR_USDC,
            "merchant.near",
        ],
        [
            "eip155:8453",
            "0xfde4C96c8593536E31F229EA8f37b2ADa2699bb2",
            "near:mainnet",
            NEAR_USDC,
            "merchant.near",
        ],
        [
            "eip155:8453",
            "USDC",
            "near:mainnet",
            NEAR_USDC,
            "merchant.near",
        ],
        // The destination must be another network's canonical Circle USDC.
        [
            "eip155:8453",
            BASE_USDC,
            "eip155:8453",
            BASE_USDC,
            "0x1111111111111111111111111111111111111111",
        ],
        [
            "eip155:8453",
            BASE_USDC,
            "near:mainnet",
            "usdt.tether-token.near",
            "merchant.near",
        ],
        [
            "eip155:8453",
            BASE_USDC,
            "near:testnet",
            NEAR_USDC,
            "merchant.testnet",
        ],
        [
            "eip155:8453",
            BASE_USDC,
            "solana:mainnet",
            NEAR_USDC,
            "merchant.near",
        ],
        // The recipient must be an account on the destination network.
        [
            "eip155:8453",
            BASE_USDC,
            "near:mainnet",
            NEAR_USDC,
            "INVALID ACCOUNT",
        ],
        // There are no wildcard rows.
        ["eip155:8453", BASE_USDC, "near:mainnet", NEAR_USDC, "*"],
        [
            "eip155:8453",
            BASE_USDC,
            "near:mainnet",
            "*",
            "merchant.near",
        ],
        [
            "eip155:8453",
            "*",
            "near:mainnet",
            NEAR_USDC,
            "merchant.near",
        ],
    ] {
        let output = allow(client_id, rejected)?;
        require_failure(&output)?;
        assert_eq!(output.stdout, b"");
    }
    // A testnet client cannot hold a mainnet route, and an unknown client
    // cannot hold any.
    for client in [testnet_client_id, Uuid::new_v4()] {
        let output = allow(client, route)?;
        require_failure(&output)?;
        assert_eq!(output.stdout, b"");
    }
    let row_count: i64 = sqlx::query_scalar("SELECT count(*) FROM near_intents_destinations")
        .fetch_one(&database.scoped)
        .await?;
    assert_eq!(row_count, 0);

    // The grant is idempotent and stores the EVM asset in canonical lowercase.
    for _ in 0..2 {
        let allowed = allow(client_id, route)?;
        require_success(&allowed)?;
        assert_eq!(
            output_field(&stdout(&allowed)?, "updated_client_id=")?,
            client_id.to_string()
        );
    }
    let rows = sqlx::query(
        "SELECT client_id, network, asset, destination_network, destination_asset, recipient \
         FROM near_intents_destinations",
    )
    .fetch_all(&database.scoped)
    .await?;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.try_get::<Uuid, _>("client_id")?, client_id);
    assert_eq!(row.try_get::<String, _>("network")?, "eip155:8453");
    assert_eq!(
        row.try_get::<String, _>("asset")?,
        BASE_USDC.to_ascii_lowercase()
    );
    assert_eq!(
        row.try_get::<String, _>("destination_network")?,
        "near:mainnet"
    );
    assert_eq!(row.try_get::<String, _>("destination_asset")?, NEAR_USDC);
    assert_eq!(row.try_get::<String, _>("recipient")?, "merchant.near");

    database.cleanup().await
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn admin_cli_migrates_and_enforces_the_full_client_lifecycle() -> TestResult {
    let Some(database) = TestDatabase::new().await? else {
        return Ok(());
    };

    let missing_url = database.directory.path("missing-database-url");
    let missing_migration = run_admin([
        OsString::from("migrate"),
        OsString::from("--database-url-file"),
        missing_url.into_os_string(),
    ])?;
    require_failure(&missing_migration)?;
    assert_eq!(missing_migration.stdout, b"");

    for _ in 0..2 {
        let migration = run_admin(database.args(&["migrate"]))?;
        require_success(&migration)?;
        assert_eq!(migration.stdout, b"");
        let scrub_marker: Option<String> =
            sqlx::query_scalar("SELECT obj_description('settlements'::regclass, 'pg_class')")
                .fetch_one(&database.scoped)
                .await?;
        assert_eq!(
            scrub_marker.as_deref(),
            Some("x402-maintenance:0003-authorization-scrub:complete")
        );
    }
    let migration_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE success = true")
            .fetch_one(&database.scoped)
            .await?;
    // 0001_initial + 0002_multichain + 0003_retry_anchors + 0004_near_intents.
    assert_eq!(migration_count, 4);

    let short_pepper = database.directory.write_secret("short-pepper", "short")?;
    let mut short_pepper_args = database.args(&["client", "create"]);
    short_pepper_args.extend([
        OsString::from("--pepper-file"),
        short_pepper.into_os_string(),
        OsString::from("--environment"),
        OsString::from("testnet"),
        OsString::from("--name"),
        OsString::from("short-pepper"),
    ]);
    let short_pepper_create = run_admin(short_pepper_args)?;
    require_failure(&short_pepper_create)?;
    assert_eq!(short_pepper_create.stdout, b"");

    let mut invalid_budget_args = database.args(&["client", "create"]);
    invalid_budget_args.extend([
        OsString::from("--pepper-file"),
        database.pepper_file.as_os_str().to_owned(),
        OsString::from("--environment"),
        OsString::from("testnet"),
        OsString::from("--name"),
        OsString::from("invalid-budget"),
        OsString::from("--daily-yocto-near"),
        OsString::from("not-a-number"),
    ]);
    let invalid_budget_create = run_admin(invalid_budget_args)?;
    require_failure(&invalid_budget_create)?;
    assert_eq!(invalid_budget_create.stdout, b"");

    let mut create_args = database.args(&["client", "create"]);
    create_args.extend([
        OsString::from("--pepper-file"),
        database.pepper_file.as_os_str().to_owned(),
        OsString::from("--environment"),
        OsString::from("testnet"),
        OsString::from("--name"),
        OsString::from("admin-integration"),
        OsString::from("--verify-rate-per-minute"),
        OsString::from("61"),
        OsString::from("--settle-rate-per-minute"),
        OsString::from("11"),
        OsString::from("--daily-yocto-near"),
        OsString::from("98765"),
    ]);
    let created = run_admin(create_args)?;
    require_success(&created)?;
    let created_stdout = stdout(&created)?;
    let client_id = Uuid::parse_str(output_field(&created_stdout, "client_id=")?)?;
    let first_raw_key = output_field(&created_stdout, "api_key=")?.to_owned();
    let first_prefix = validate_api_key(&first_raw_key, "test")?;
    assert_eq!(created_stdout.matches(&first_raw_key).count(), 1);
    assert!(!stderr(&created)?.contains(&first_raw_key));
    assert_eq!(created_stdout.lines().count(), 2);

    let client_row = sqlx::query(
        "SELECT name, environment, status, daily_budget_yocto_near::text AS budget, \
         verify_rate_per_minute, settle_rate_per_minute FROM api_clients WHERE id = $1",
    )
    .bind(client_id)
    .fetch_one(&database.scoped)
    .await?;
    assert_eq!(
        client_row.try_get::<String, _>("name")?,
        "admin-integration"
    );
    assert_eq!(client_row.try_get::<String, _>("environment")?, "testnet");
    assert_eq!(client_row.try_get::<String, _>("status")?, "active");
    assert_eq!(client_row.try_get::<String, _>("budget")?, "98765");
    assert_eq!(client_row.try_get::<i32, _>("verify_rate_per_minute")?, 61);
    assert_eq!(client_row.try_get::<i32, _>("settle_rate_per_minute")?, 11);

    let first_key_row =
        sqlx::query("SELECT key_prefix, key_digest, status FROM api_keys WHERE client_id = $1")
            .bind(client_id)
            .fetch_one(&database.scoped)
            .await?;
    assert_eq!(
        first_key_row.try_get::<String, _>("key_prefix")?,
        first_prefix
    );
    assert_eq!(first_key_row.try_get::<String, _>("status")?, "active");
    let first_digest = digest_api_key(database.pepper.as_bytes(), first_raw_key.as_bytes())?;
    assert_eq!(
        first_key_row.try_get::<Vec<u8>, _>("key_digest")?,
        first_digest
    );

    let unknown_client = Uuid::new_v4();
    let mut missing_rotate_args = database.args(&["client", "rotate"]);
    missing_rotate_args.extend([
        OsString::from("--pepper-file"),
        database.pepper_file.as_os_str().to_owned(),
        OsString::from("--client-id"),
        OsString::from(unknown_client.to_string()),
    ]);
    let missing_rotate = run_admin(missing_rotate_args)?;
    require_failure(&missing_rotate)?;
    assert_eq!(missing_rotate.stdout, b"");

    let mut wrong_network_args = database.args(&["client", "allow-payee"]);
    wrong_network_args.extend([
        OsString::from("--client-id"),
        OsString::from(client_id.to_string()),
        OsString::from("--network"),
        OsString::from("near:mainnet"),
        OsString::from("--asset"),
        OsString::from(TEST_ASSET),
        OsString::from("--pay-to"),
        OsString::from(TEST_PAYEE),
    ]);
    let wrong_network = run_admin(wrong_network_args)?;
    require_failure(&wrong_network)?;
    assert_eq!(wrong_network.stdout, b"");

    let mut invalid_payee_args = database.args(&["client", "allow-payee"]);
    invalid_payee_args.extend([
        OsString::from("--client-id"),
        OsString::from(client_id.to_string()),
        OsString::from("--network"),
        OsString::from("near:testnet"),
        OsString::from("--asset"),
        OsString::from("INVALID ACCOUNT"),
        OsString::from("--pay-to"),
        OsString::from(TEST_PAYEE),
    ]);
    let invalid_payee = run_admin(invalid_payee_args)?;
    require_failure(&invalid_payee)?;
    assert_eq!(invalid_payee.stdout, b"");

    let mut allow_args = database.args(&["client", "allow-payee"]);
    allow_args.extend([
        OsString::from("--client-id"),
        OsString::from(client_id.to_string()),
        OsString::from("--network"),
        OsString::from("near:testnet"),
        OsString::from("--asset"),
        OsString::from(TEST_ASSET),
        OsString::from("--pay-to"),
        OsString::from(TEST_PAYEE),
    ]);
    for _ in 0..2 {
        let allowed = run_admin(allow_args.clone())?;
        require_success(&allowed)?;
        let allowed_stdout = stdout(&allowed)?;
        assert!(!allowed_stdout.contains(&first_raw_key));
        assert_eq!(
            output_field(&allowed_stdout, "updated_client_id=")?,
            client_id.to_string()
        );
    }
    let payee_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM api_client_payees \
         WHERE client_id = $1 AND network = 'near:testnet' AND asset = $2 AND pay_to = $3",
    )
    .bind(client_id)
    .bind(TEST_ASSET)
    .bind(TEST_PAYEE)
    .fetch_one(&database.scoped)
    .await?;
    assert_eq!(payee_count, 1);

    let mut invalid_set_budget_args = database.args(&["client", "set-budget"]);
    invalid_set_budget_args.extend([
        OsString::from("--client-id"),
        OsString::from(client_id.to_string()),
        OsString::from("--daily-yocto-near"),
        OsString::from("-1"),
    ]);
    let invalid_set_budget = run_admin(invalid_set_budget_args)?;
    require_failure(&invalid_set_budget)?;
    assert_eq!(invalid_set_budget.stdout, b"");

    let mut set_budget_args = database.args(&["client", "set-budget"]);
    set_budget_args.extend([
        OsString::from("--client-id"),
        OsString::from(client_id.to_string()),
        OsString::from("--daily-yocto-near"),
        OsString::from("123456"),
    ]);
    let budget_updated = run_admin(set_budget_args)?;
    require_success(&budget_updated)?;
    assert!(!stdout(&budget_updated)?.contains(&first_raw_key));
    let updated_budget: String =
        sqlx::query_scalar("SELECT daily_budget_yocto_near::text FROM api_clients WHERE id = $1")
            .bind(client_id)
            .fetch_one(&database.scoped)
            .await?;
    assert_eq!(updated_budget, "123456");

    let mut rotate_args = database.args(&["client", "rotate"]);
    rotate_args.extend([
        OsString::from("--pepper-file"),
        database.pepper_file.as_os_str().to_owned(),
        OsString::from("--client-id"),
        OsString::from(client_id.to_string()),
    ]);
    let rotated = run_admin(rotate_args)?;
    require_success(&rotated)?;
    let rotated_stdout = stdout(&rotated)?;
    let second_raw_key = output_field(&rotated_stdout, "api_key=")?.to_owned();
    let second_prefix = validate_api_key(&second_raw_key, "test")?;
    assert_ne!(second_prefix, first_prefix);
    assert_eq!(rotated_stdout.matches(&second_raw_key).count(), 1);
    assert!(!rotated_stdout.contains(&first_raw_key));
    assert!(!stderr(&rotated)?.contains(&second_raw_key));
    assert_eq!(rotated_stdout.lines().count(), 2);

    let key_rows = sqlx::query(
        "SELECT key_prefix, key_digest, status FROM api_keys \
         WHERE client_id = $1 ORDER BY created_at",
    )
    .bind(client_id)
    .fetch_all(&database.scoped)
    .await?;
    assert_eq!(key_rows.len(), 2);
    let active_row = key_rows
        .iter()
        .find(|row| matches!(row.try_get::<String, _>("status").as_deref(), Ok("active")))
        .ok_or_else(|| io::Error::other("rotated active key is missing"))?;
    assert_eq!(
        active_row.try_get::<String, _>("key_prefix")?,
        second_prefix
    );
    let second_digest = digest_api_key(database.pepper.as_bytes(), second_raw_key.as_bytes())?;
    assert_eq!(
        active_row.try_get::<Vec<u8>, _>("key_digest")?,
        second_digest
    );
    let revoked_count = key_rows
        .iter()
        .filter(|row| matches!(row.try_get::<String, _>("status").as_deref(), Ok("revoked")))
        .count();
    assert_eq!(revoked_count, 1);

    let mut revoke_args = database.args(&["client", "revoke"]);
    revoke_args.extend([
        OsString::from("--client-id"),
        OsString::from(client_id.to_string()),
    ]);
    let revoked = run_admin(revoke_args.clone())?;
    require_success(&revoked)?;
    let revoked_stdout = stdout(&revoked)?;
    assert!(!revoked_stdout.contains(&first_raw_key));
    assert!(!revoked_stdout.contains(&second_raw_key));
    assert_eq!(
        output_field(&revoked_stdout, "revoked_client_id=")?,
        client_id.to_string()
    );

    let client_status: String = sqlx::query_scalar("SELECT status FROM api_clients WHERE id = $1")
        .bind(client_id)
        .fetch_one(&database.scoped)
        .await?;
    let active_key_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM api_keys WHERE client_id = $1 AND status = 'active'",
    )
    .bind(client_id)
    .fetch_one(&database.scoped)
    .await?;
    assert_eq!(client_status, "revoked");
    assert_eq!(active_key_count, 0);

    let second_revoke = run_admin(revoke_args)?;
    require_failure(&second_revoke)?;
    assert_eq!(second_revoke.stdout, b"");

    let active_client_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM api_clients WHERE status = 'active'")
            .fetch_one(&database.scoped)
            .await?;
    assert_eq!(active_client_count, 0);

    database.cleanup().await
}
