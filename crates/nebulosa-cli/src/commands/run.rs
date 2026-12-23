//! `nebulosa run` Pterodactyl-friendly non-interactive runtime entrypoint.

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use clap::Args;
use nebulosa_app::{
    ClockPort, GuildConfigService, HelpCatalog, NebulosaCaches, SystemClock, Translator,
};
use nebulosa_db::{DbConfig, DualDbAdapter, OutboxWorkerConfig};
use nebulosa_discord::{BotDependencies, DiscordBot, DiscordRuntimeConfig};
use nebulosa_render::CardRenderer;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::commands::doctor::{CheckStatus, DiagnosticReport, run_diagnostics};
use crate::config::{
    CliError, LoadedRuntimeConfig, RetentionTomlConfig, is_placeholder_secret, mask_database_url,
};

const RETENTION_SWEEP_INTERVAL: Duration = Duration::from_hours(6);
const RETENTION_BATCH_LIMIT: u32 = 500;
const MS_PER_DAY: i64 = 86_400_000;

/// Arguments for `nebulosa run`.
#[derive(Debug, Clone, Copy, Default, Args)]
pub struct RunArgs {
    /// Validate startup prerequisites and exit immediately without entering the runtime loop.
    #[arg(long)]
    pub check_only: bool,
}

/// Resolved runtime wiring inputs built from [`LoadedRuntimeConfig`].
#[derive(Debug, Clone)]
pub struct RuntimeWiringPlan {
    /// Local Turso + optional Supabase Postgres pool configuration.
    pub db_config: DbConfig,
    /// Outbox drain + keepalive worker configuration.
    pub outbox_config: OutboxWorkerConfig,
    /// Discord Gateway & command sync configuration.
    pub discord_config: DiscordRuntimeConfig,
    /// Maximum concurrent animated WebP card renders.
    pub max_concurrent_renders: usize,
    /// Animated WebP framerate wired into `CardRenderer::with_animation_fps`.
    pub animation_fps: u32,
}

/// Validates non-interactive startup prerequisites and logs masked telemetry.
///
/// # Errors
///
/// Returns [`CliError::PreflightFailed`] or [`CliError::Config`] if critical
/// runtime prerequisites fail or Discord credentials / `DEV_GUILD_ID` are invalid.
pub fn preflight_startup(cfg: &LoadedRuntimeConfig) -> Result<DiagnosticReport, CliError> {
    let report = run_diagnostics(cfg);
    for item in &report.items {
        match item.status {
            CheckStatus::Ok => {
                tracing::info!(check = item.check, detail = %item.message, "startup check ok");
            }
            CheckStatus::Warn => {
                tracing::warn!(
                    check = item.check,
                    detail = %item.message,
                    hint = item.hint.as_deref().unwrap_or(""),
                    "startup check warning"
                );
            }
            CheckStatus::Fail => {
                tracing::error!(
                    check = item.check,
                    detail = %item.message,
                    hint = item.hint.as_deref().unwrap_or(""),
                    "startup check failed"
                );
            }
        }
    }

    if report.has_failures(false) {
        return Err(CliError::PreflightFailed(
            "one or more critical startup checks failed; run `nebulosa doctor`".to_owned(),
        ));
    }

    let has_live_token = cfg
        .discord_token
        .as_ref()
        .is_some_and(|tok| !is_placeholder_secret(tok.expose()));
    if !has_live_token || cfg.parsed_application_id().is_none() {
        return Err(CliError::PreflightFailed(
            "DISCORD_TOKEN and valid DISCORD_APPLICATION_ID are required for `nebulosa run`"
                .to_owned(),
        ));
    }

    let dev_guild_id = cfg.parsed_dev_guild_id()?;

    tracing::info!(
        pterodactyl = cfg.is_pterodactyl,
        turso_db = %cfg.turso_db_path.display(),
        supabase = %cfg
            .supabase_database_url
            .as_ref()
            .map_or_else(|| "local-only".to_owned(), |u| mask_database_url(u.expose())),
        assets_dir = %cfg.assets_dir.display(),
        dev_guild_id = ?dev_guild_id,
        "Nebulosa startup preflight passed"
    );

    Ok(report)
}

/// Builds the typed runtime wiring plan from validated [`LoadedRuntimeConfig`].
///
/// # Errors
///
/// Returns [`CliError`] if TOML validation, credentials, or `DEV_GUILD_ID` are invalid.
pub fn build_runtime_wiring(cfg: &LoadedRuntimeConfig) -> Result<RuntimeWiringPlan, CliError> {
    let default_locale = cfg.toml.validate()?;
    let token = cfg
        .discord_token
        .as_ref()
        .filter(|tok| !is_placeholder_secret(tok.expose()))
        .map(|tok| tok.expose().to_owned())
        .ok_or_else(|| {
            CliError::PreflightFailed("DISCORD_TOKEN is missing or placeholder".to_owned())
        })?;
    let application_id = cfg.parsed_application_id().ok_or_else(|| {
        CliError::PreflightFailed("DISCORD_APPLICATION_ID is missing or invalid".to_owned())
    })?;
    let dev_guild_id = cfg.parsed_dev_guild_id()?;

    let db_config = DbConfig {
        turso_path: cfg.turso_db_path.clone(),
        supabase_url: cfg
            .supabase_database_url
            .as_ref()
            .map(|s| s.expose().to_owned()),
        supabase_max_connections: cfg.toml.database.supabase_max_connections,
        transcript_sync_max_bytes: cfg.toml.database.transcript_sync_max_bytes,
    };
    db_config
        .validate()
        .map_err(|err| CliError::Config(err.to_string()))?;

    let outbox_config = OutboxWorkerConfig {
        batch_size: cfg.toml.database.outbox_batch_size,
        keepalive_interval: Duration::from_secs(cfg.toml.database.keepalive_interval_secs),
        ..OutboxWorkerConfig::default()
    };

    let discord_config = DiscordRuntimeConfig {
        token,
        application_id,
        dev_guild_id,
        default_locale,
    };

    Ok(RuntimeWiringPlan {
        db_config,
        outbox_config,
        discord_config,
        max_concurrent_renders: cfg.toml.render.max_concurrent_renders,
        animation_fps: cfg.toml.render.animation_fps,
    })
}

/// Runs startup preflight and launches the full Dual-DB + Takumi + Twilight Gateway runtime
/// until `Ctrl-C` or `SIGTERM` graceful shutdown.
pub async fn execute(args: RunArgs) -> ExitCode {
    let cfg = match LoadedRuntimeConfig::load_from_process() {
        Ok(cfg) => cfg,
        Err(err) => {
            tracing::error!(error = %err, "failed to load runtime configuration");
            return ExitCode::FAILURE;
        }
    };

    if let Err(err) = preflight_startup(&cfg) {
        tracing::error!(error = %err, "aborting startup");
        return ExitCode::FAILURE;
    }

    if args.check_only {
        tracing::info!("check-only mode enabled; exiting cleanly");
        return ExitCode::SUCCESS;
    }

    match run_live_runtime(&cfg).await {
        Ok(()) => {
            tracing::info!("Nebulosa shutdown complete");
            ExitCode::SUCCESS
        }
        Err(err) => {
            tracing::error!(error = %err, "Nebulosa runtime exited with error");
            ExitCode::FAILURE
        }
    }
}

async fn run_live_runtime(cfg: &LoadedRuntimeConfig) -> Result<(), Box<dyn std::error::Error>> {
    let plan = build_runtime_wiring(cfg)?;

    let hydration = DualDbAdapter::hydrate_from_supabase_if_missing(&plan.db_config).await?;
    if hydration.hydrated {
        tracing::info!(
            rows_restored = hydration.rows_restored,
            max_sync_seq = hydration.max_sync_seq,
            "cold-start hydration restored local Turso DB from Supabase"
        );
    }

    let db = Arc::new(DualDbAdapter::open(plan.db_config).await?);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let outbox_handle = db.spawn_outbox_worker(plan.outbox_config, shutdown_rx.clone());
    let retention_handle = spawn_retention_worker(
        Arc::clone(&db),
        &cfg.toml.retention_days,
        shutdown_rx.clone(),
    );

    let translator = Arc::new(Translator::new()?);
    let renderer = Arc::new(
        CardRenderer::from_assets_dir(
            &cfg.assets_dir,
            plan.max_concurrent_renders,
            Arc::clone(&translator),
        )?
        .with_animation_fps(plan.animation_fps),
    );

    let caches = NebulosaCaches::default();
    let guild_configs = Arc::new(GuildConfigService::new(
        Arc::clone(&db) as Arc<dyn nebulosa_app::GuildConfigRepo>,
        caches.clone(),
    ));
    let help_catalog = Arc::new(HelpCatalog::standard());

    let deps = BotDependencies::new(
        guild_configs,
        help_catalog,
        translator,
        caches,
        Arc::clone(&db) as Arc<dyn nebulosa_app::StoragePort>,
        renderer,
    )
    .with_moderation_repo(Arc::clone(&db) as Arc<dyn nebulosa_app::ModerationRepo>)
    .with_ticket_repo(Arc::clone(&db) as Arc<dyn nebulosa_app::TicketRepo>)
    .with_transcripts(Arc::clone(&db) as Arc<dyn nebulosa_app::TranscriptStore>)
    .with_economy_repo(Arc::clone(&db) as Arc<dyn nebulosa_app::EconomyRepo>)
    .with_audit_repo(Arc::clone(&db) as Arc<dyn nebulosa_app::AuditLogRepo>);

    let signal_tx = shutdown_tx.clone();
    let signal_task = tokio::spawn(async move {
        wait_for_shutdown_signal().await;
        tracing::info!("shutdown signal received; closing Discord shards and outbox worker");
        let _ = signal_tx.send(true);
    });

    let bot_result = DiscordBot::new(plan.discord_config, deps)
        .run(shutdown_rx)
        .await;

    let _ = shutdown_tx.send(true);
    signal_task.abort();
    if let Err(join_err) = retention_handle.await {
        tracing::warn!(error = %join_err, "retention worker join failed during shutdown");
    }
    if let Err(join_err) = outbox_handle.await {
        tracing::warn!(error = %join_err, "outbox worker join failed during shutdown");
    }

    bot_result?;
    Ok(())
}

fn spawn_retention_worker(
    db: Arc<DualDbAdapter>,
    retention: &RetentionTomlConfig,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    let infraction_days = retention.infractions;
    let audit_log_days = retention.audit_logs;
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(RETENTION_SWEEP_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            if *shutdown.borrow() {
                break;
            }
            tokio::select! {
                biased;
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    let now_ms = SystemClock.now_epoch_ms();
                    let inf_cutoff = now_ms.saturating_sub(i64::from(infraction_days).saturating_mul(MS_PER_DAY));
                    let audit_cutoff = now_ms.saturating_sub(i64::from(audit_log_days).saturating_mul(MS_PER_DAY));

                    let mut total_inf = 0_u64;
                    loop {
                        if *shutdown.borrow() {
                            break;
                        }
                        match db.purge_expired_infractions(inf_cutoff, RETENTION_BATCH_LIMIT).await {
                            Ok(purged) => {
                                total_inf += purged;
                                if purged < u64::from(RETENTION_BATCH_LIMIT) {
                                    break;
                                }
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, "expired infraction retention sweep failed");
                                break;
                            }
                        }
                    }
                    if total_inf > 0 {
                        tracing::info!(purged = total_inf, days = infraction_days, "purged expired inactive infractions");
                    }

                    let mut total_audit = 0_u64;
                    loop {
                        if *shutdown.borrow() {
                            break;
                        }
                        match db.purge_expired_audit_logs(audit_cutoff, RETENTION_BATCH_LIMIT).await {
                            Ok(purged) => {
                                total_audit += purged;
                                if purged < u64::from(RETENTION_BATCH_LIMIT) {
                                    break;
                                }
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, "expired audit log retention sweep failed");
                                break;
                            }
                        }
                    }
                    if total_audit > 0 {
                        tracing::info!(purged = total_audit, days = audit_log_days, "purged expired audit logs");
                    }
                }
            }
        }
    })
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut sigterm) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = sigterm.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use nebulosa_domain::Locale;

    use crate::config::{AppTomlConfig, SecretString};

    use super::*;

    fn sample_cfg(dir: &std::path::Path, token: &str) -> LoadedRuntimeConfig {
        LoadedRuntimeConfig {
            env_path: dir.join(".env"),
            env_file_exists: false,
            config_path: dir.join("nebulosa.toml"),
            toml_file_exists: false,
            discord_token: Some(SecretString::new(token.to_owned())),
            discord_application_id: Some("123456789".to_owned()),
            dev_guild_id: None,
            turso_db_path: dir.join("nebulosa.db"),
            supabase_database_url: None,
            assets_dir: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../Nebulosa-Assets"),
            rust_log: "info".to_owned(),
            is_pterodactyl: false,
            toml: AppTomlConfig::default(),
        }
    }

    #[test]
    fn run_preflight_requires_real_discord_credentials_and_valid_assets()
    -> Result<(), Box<dyn std::error::Error>> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("nebulosa_run_test_{nanos}"));
        std::fs::create_dir_all(&dir)?;

        let placeholder_cfg = sample_cfg(&dir, "replace-with-bot-token");
        assert!(preflight_startup(&placeholder_cfg).is_err());

        let valid_cfg = sample_cfg(&dir, "real-bot-token-abc123");
        let report = preflight_startup(&valid_cfg)?;
        assert!(!report.has_failures(false));

        let mut bad_dev_guild = sample_cfg(&dir, "real-bot-token-abc123");
        bad_dev_guild.dev_guild_id = Some("0".to_owned());
        assert!(preflight_startup(&bad_dev_guild).is_err());

        let mut with_dev_guild = sample_cfg(&dir, "real-bot-token-abc123");
        with_dev_guild.dev_guild_id = Some("987654321".to_owned());
        let plan = build_runtime_wiring(&with_dev_guild)?;
        assert_eq!(plan.discord_config.application_id.get(), 123_456_789);
        assert_eq!(
            plan.discord_config
                .dev_guild_id
                .map(nebulosa_domain::GuildId::get),
            Some(987_654_321)
        );
        assert_eq!(plan.discord_config.default_locale, Locale::Es);
        assert_eq!(plan.max_concurrent_renders, 2);
        assert_eq!(plan.animation_fps, 24);
        assert_eq!(
            plan.db_config.transcript_sync_max_bytes,
            nebulosa_db::DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES
        );

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
