//! Entrypoint binary (`nebulosa`) for interactive setup, diagnostics, and bot runtime.

use std::process::ExitCode;

use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(name = "nebulosa", version, about = "Nebulosa Discord bot CLI")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Launch interactive configuration setup wizard.
    Setup,
    /// Validate runtime environment, databases, fonts, and Discord connectivity.
    Doctor,
    /// Start the Nebulosa Discord bot runtime.
    Run,
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}

#[tokio::main]
async fn main() -> ExitCode {
    nebulosa_discord::install_tls_provider();
    init_tracing();

    let cli = Cli::parse();
    match cli.command {
        Command::Setup => {
            tracing::info!("nebulosa setup command scaffold ready");
            ExitCode::SUCCESS
        }
        Command::Doctor => {
            tracing::info!("nebulosa doctor command scaffold ready");
            ExitCode::SUCCESS
        }
        Command::Run => {
            tracing::info!("nebulosa run command scaffold ready");
            ExitCode::SUCCESS
        }
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;

    #[derive(Debug, Deserialize)]
    struct AppConfig {
        runtime: RuntimeConfig,
        database: DatabaseConfig,
        render: RenderConfig,
        retention_days: RetentionConfig,
    }

    #[derive(Debug, Deserialize)]
    struct RuntimeConfig {
        default_locale: String,
    }

    #[derive(Debug, Deserialize)]
    struct DatabaseConfig {
        supabase_max_connections: u32,
        outbox_batch_size: u32,
        keepalive_interval_secs: u64,
    }

    #[derive(Debug, Deserialize)]
    struct RenderConfig {
        max_concurrent_renders: usize,
        animation_fps: u32,
    }

    #[derive(Debug, Deserialize)]
    struct RetentionConfig {
        transcripts: u32,
        infractions: u32,
        audit_logs: u32,
    }

    #[test]
    fn cli_subcommands_and_example_toml_parse() -> Result<(), Box<dyn std::error::Error>> {
        for sub in ["setup", "doctor", "run"] {
            let parsed = Cli::try_parse_from(["nebulosa", sub])?;
            assert!(matches!(
                (sub, parsed.command),
                ("setup", Command::Setup) | ("doctor", Command::Doctor) | ("run", Command::Run)
            ));
        }

        let example = include_str!("../../../nebulosa.example.toml");
        let cfg: AppConfig = toml::from_str(example)?;
        assert_eq!(cfg.runtime.default_locale, "es");
        assert!(cfg.database.supabase_max_connections <= nebulosa_db::MAX_SUPABASE_CONNECTIONS);
        assert!(cfg.render.max_concurrent_renders >= 1);
        assert!(cfg.render.animation_fps > 0);
        assert!(cfg.database.outbox_batch_size > 0);
        assert!(cfg.database.keepalive_interval_secs > 0);
        assert!(cfg.retention_days.transcripts > 0);
        assert!(cfg.retention_days.infractions > 0);
        assert!(cfg.retention_days.audit_logs > 0);
        Ok(())
    }
}
