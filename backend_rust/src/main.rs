use backend_rust::services::currency_service::CurrencyService;
use backend_rust::services::identity::OpenFigiResolver;
use backend_rust::{get_cors_options, parse_allowed_origins};
use backend_rust::auth::{finalise_auth, StartupConfig};
use backend_rust::build_rocket;
use backend_rust::db;

/// Print the OpenAPI document and exit, before touching configuration, the
/// database, or the network.
///
/// This is checked **first** on purpose: CI runs it with no `OIDC_*` variables and
/// no secret key, so if the configuration refusal ran before it, generating the
/// document would exit 1 in exactly the environment that needs it most.
fn print_openapi_requested() -> bool {
    std::env::args().any(|arg| arg == "--print-openapi")
}

/// Print the backup bundle schema and exit, before touching configuration, the
/// database, or the network — the same contract `--print-openapi` holds, and for
/// the same reason: CI runs it with no `OIDC_*` variables and no secret key.
fn print_backup_schema_requested() -> bool {
    std::env::args().any(|arg| arg == "--print-backup-schema")
}

/// Repair the assets that predate the resolver, then exit. A dry run unless `--apply` is
/// also present.
///
/// Checked before configuration for the same reason the print flags are: the operator runs
/// this on a pod that holds `DATABASE_URL` and no OIDC configuration, and a configuration
/// refusal in front of it would make the command unusable exactly where it is needed.
fn reresolve_identity_requested() -> bool {
    std::env::args().any(|arg| arg == "--reresolve-identity")
}

/// Whether `--reresolve-identity` should write. Dry run is the default: the command's output
/// is the thing an operator reads, and a repair that writes before it has shown what it would
/// write is a repair nobody can review first. An `--apply` without `--reresolve-identity`
/// does nothing, so this is only read inside that branch.
fn apply_requested() -> bool {
    std::env::args().any(|arg| arg == "--apply")
}

/// Whether `--reresolve-identity` should also re-resolve rows that already have an automated
/// identity, not just fill the missing ones.
///
/// O9 decided the cache has **no TTL**, so a wrong resolution never expires on a timer —
/// `--force` is the explicit replacement, and without it a bad symbol would be permanent.
/// It still never touches a `source='human'` row: a human's listing choice outranks the
/// resolver permanently. Combinable with `--apply`; alone it prints what would change and
/// writes nothing, like the fill-missing mode.
fn force_requested() -> bool {
    std::env::args().any(|arg| arg == "--force")
}

/// Refuse to start, naming the reason.
///
/// `exit(1)` rather than `return Err`: `main`'s error type is `rocket::Error`,
/// which has no variant for "the operator configured this wrong", and routing a
/// configuration refusal through it buries the message in a launch failure.
fn refuse(err: anyhow::Error) -> ! {
    eprintln!("startup refused: {err}");
    std::process::exit(1);
}

/// The process's OpenFIGI client — one construction site, and the only one outside the
/// module that owns the type.
///
/// Both entry points take it from here: the server, which hands it to `build_rocket`, and
/// `--reresolve-identity`. `scripts/check_pricing_seam.sh` counts constructions in this file
/// and refuses a second, because a client built somewhere else can drift from the one
/// `OpenFigiResolver` parses responses with. The key is optional because the deployment does
/// not hold one yet; without it the resolver batches ten ISINs per request instead of a
/// hundred (§5.3) — a slower repair, not a broken one.
fn openfigi_resolver() -> OpenFigiResolver {
    // An empty value is "not set". `var(...).ok()` alone keeps `Some("")`, which sends an
    // empty `X-OPENFIGI-APIKEY`, earns a 4xx that classifies as `ProviderDown`, and turns
    // every resolution into an outage without saying so.
    OpenFigiResolver::new(
        std::env::var("OPENFIGI_API_KEY").ok().filter(|key| !key.trim().is_empty()),
    )
}

#[rocket::main]
async fn main() -> Result<(), rocket::Error> {
    if print_openapi_requested() {
        println!("{}", backend_rust::openapi::document_json());
        return Ok(());
    }

    if print_backup_schema_requested() {
        println!("{}", backend_rust::backup::schema::document_json());
        return Ok(());
    }

    if reresolve_identity_requested() {
        // No migrator here on purpose: `sqlx::migrate!` at startup is the app's decision, and
        // a repair command that changes the schema is a repair command an operator runs
        // without knowing what it did. An unmigrated database fails the queries below and
        // exits non-zero, naming the error.
        let Some(database_url) = std::env::var("DATABASE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
        else {
            refuse(anyhow::anyhow!(
                "DATABASE_URL is required by --reresolve-identity. Postgres-only: there is \
                 no SQLite fallback"
            ));
        };
        let pool = match db::connect(&database_url).await {
            Ok(pool) => pool,
            Err(e) => refuse(anyhow::anyhow!("cannot connect to DATABASE_URL: {e}")),
        };
        // The same resolver the server builds, so a repair resolves the way a write does.
        let resolver = openfigi_resolver();
        match backend_rust::repair::reresolve_identity(
            &pool,
            &resolver,
            apply_requested(),
            force_requested(),
        )
        .await
        {
            Ok(_) => return Ok(()),
            // A database error is the only failure: an unresolved row is a report, not a
            // failure (§7's import column).
            Err(e) => {
                eprintln!("reresolve-identity failed: {e:#}");
                std::process::exit(1);
            }
        }
    }

    let cfg = match StartupConfig::from_env() {
        Ok(cfg) => cfg,
        Err(e) => refuse(e),
    };

    // Postgres only: there is no default and no SQLite fallback. A default that
    // silently opened a file database is the opposite of this configuration's purpose,
    // so a missing value names what is missing and stops.
    let Some(database_url) = std::env::var("DATABASE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
    else {
        refuse(anyhow::anyhow!(
            "DATABASE_URL is required. Postgres-only: there is no SQLite fallback. \
             Local: nix-shell -p postgresql_18 --run 'bash scripts/dev-db.sh', then \
             export DATABASE_URL=postgres://postgres@127.0.0.1:55432/prism"
        ));
    };

    let pool = match db::connect(&database_url).await {
        Ok(pool) => pool,
        Err(e) => refuse(anyhow::anyhow!("cannot connect to DATABASE_URL: {e}")),
    };

    // Migrations run before the pool serves anything else. This replaces `init_db`,
    // whose `PRAGMA table_info` guards were a hand-rolled migrator, and whose
    // `CREATE TABLE IF NOT EXISTS` could never alter a table it had already made —
    // which is why `migrate_split_sync_key` had to detect shape by column instead.
    if let Err(e) = sqlx::migrate!("./migrations").run(&pool).await {
        refuse(anyhow::anyhow!("migrations failed: {e}"));
    }

    // After the migrator, because both of its statements name tables the migrator
    // creates. See the function's doc comment for what depends on it.
    if let Err(e) = backend_rust::ensure_bootstrap_owner(&pool, &cfg).await {
        refuse(e);
    }

    let auth = match finalise_auth(&pool, &cfg).await {
        Ok(auth) => auth,
        Err(e) => refuse(e),
    };

    let currency_service = CurrencyService::new();

    // The one client this process runs on, threaded into `build_rocket` — the same rule
    // `currency_service` follows, and the gate script's rule 2 enforces.
    let identity = std::sync::Arc::new(openfigi_resolver());

    let origins = parse_allowed_origins(std::env::var("ALLOWED_ORIGINS").ok().as_deref());
    eprintln!("ALLOWED_ORIGINS -> CORS origins: {:?}", origins);

    let cors = get_cors_options(origins);

    let backup_cfg = backend_rust::backup::BackupConfig::from_env();
    if backup_cfg.allow_price_restore {
        eprintln!("WARN: BACKUP_ALLOW_PRICE_RESTORE is on; a restore may write asset_prices rows");
    } else if let Some(raw) = std::env::var("BACKUP_ALLOW_PRICE_RESTORE").ok()
        && !backend_rust::backup::BackupConfig::is_recognised(&raw)
    {
        // An operator who wrote `on` or `enabled` believes price restore is enabled.
        // Saying nothing would leave them believing it while restores quietly refuse.
        // A value in either accepted set is a decision and stays quiet: warning about
        // `0` would train operators to ignore the warning above this one.
        eprintln!("WARN: BACKUP_ALLOW_PRICE_RESTORE={raw:?} is not recognised; price restore stays off (1/true/yes to enable, 0/false/no to disable)");
    }

    let agent_cfg = backend_rust::agent::AgentConfig::from_env();
    if !agent_cfg.mcp_mount {
        eprintln!("WARN: AGENT_MCP_MOUNT is off; the /mcp agent surface will not be mounted");
    }

    build_rocket(
        pool,
        currency_service,
        identity,
        cors,
        auth,
        backup_cfg,
        agent_cfg,
    )
    .launch()
    .await?;
    Ok(())
}
