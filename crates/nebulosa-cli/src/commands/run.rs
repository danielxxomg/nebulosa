//! `nebulosa run` Pterodactyl-friendly non-interactive runtime entrypoint.

use std::process::ExitCode;

use clap::Args;

use crate::commands::doctor::{CheckStatus, DiagnosticReport, run_diagnostics};
use crate::config::{CliError, LoadedRuntimeConfig, is_placeholder_secret, mask_database_url};

/// Arguments for `nebulosa run`.
#[derive(Debug, Clone, Copy, Default, Args)]
pub struct RunArgs {
    /// Validate startup prerequisites and exit immediately without entering the runtime loop.
    #[arg(long)]
    pub check_only: bool,
}

/// Validates non-interactive startup prerequisites and logs masked telemetry.
///
/// # Errors
///
/// Returns [`CliError::PreflightFailed`] if critical runtime prerequisites fail
/// or Discord credentials are missing/placeholders.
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

    tracing::info!(
        pterodactyl = cfg.is_pterodactyl,
        turso_db = %cfg.turso_db_path.display(),
        supabase = %cfg
            .supabase_database_url
            .as_ref()
            .map_or_else(|| "local-only".to_owned(), |u| mask_database_url(u.expose())),
        assets_dir = %cfg.assets_dir.display(),
        "Nebulosa startup preflight passed"
    );

    Ok(report)
}

/// Runs startup preflight and enters the runtime loop stub until shutdown signal.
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

    tracing::info!(
        "Nebulosa runtime stub online (full Turso/Supabase sync and Discord Gateway wired in T7-T8); press Ctrl-C to stop"
    );
    match tokio::signal::ctrl_c().await {
        Ok(()) => {
            tracing::info!("shutdown signal received; exiting cleanly");
            ExitCode::SUCCESS
        }
        Err(err) => {
            tracing::error!(error = %err, "failed waiting for shutdown signal");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::config::{AppTomlConfig, SecretString};

    use super::*;

    #[test]
    fn run_preflight_requires_real_discord_credentials_and_valid_assets()
    -> Result<(), Box<dyn std::error::Error>> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("nebulosa_run_test_{nanos}"));
        std::fs::create_dir_all(&dir)?;

        let placeholder_cfg = LoadedRuntimeConfig {
            env_path: dir.join(".env"),
            env_file_exists: false,
            config_path: dir.join("nebulosa.toml"),
            toml_file_exists: false,
            discord_token: Some(SecretString::new("replace-with-bot-token".to_owned())),
            discord_application_id: Some("123456789".to_owned()),
            turso_db_path: dir.join("nebulosa.db"),
            supabase_database_url: None,
            assets_dir: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../Nebulosa-Assets"),
            rust_log: "info".to_owned(),
            is_pterodactyl: false,
            toml: AppTomlConfig::default(),
        };
        assert!(preflight_startup(&placeholder_cfg).is_err());

        let valid_cfg = LoadedRuntimeConfig {
            discord_token: Some(SecretString::new("real-bot-token-abc123".to_owned())),
            ..placeholder_cfg
        };
        let report = preflight_startup(&valid_cfg)?;
        assert!(!report.has_failures(false));

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
