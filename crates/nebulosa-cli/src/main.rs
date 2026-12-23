//! Entrypoint binary (`nebulosa`) for interactive setup, diagnostics, and bot runtime.

pub mod commands;
pub mod config;

use std::process::ExitCode;

use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

use commands::doctor::DoctorArgs;
use commands::run::RunArgs;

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
    /// Validate runtime environment, databases, fonts, and locale parity.
    Doctor(DoctorArgs),
    /// Start the Nebulosa Discord bot runtime.
    Run(RunArgs),
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}

fn build_tokio_runtime() -> Result<tokio::runtime::Runtime, std::io::Error> {
    let default_workers = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 4));
    let worker_threads = std::env::var("TOKIO_WORKER_THREADS")
        .ok()
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .filter(|&n| (1..=64).contains(&n))
        .unwrap_or(default_workers);

    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(worker_threads)
        .enable_all()
        .build()
}

fn main() -> ExitCode {
    nebulosa_discord::install_tls_provider();
    init_tracing();

    let cli = Cli::parse();
    match cli.command {
        Command::Setup => match commands::setup::execute() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                tracing::error!(error = %err, "nebulosa setup failed");
                ExitCode::FAILURE
            }
        },
        Command::Doctor(args) if !args.live => commands::doctor::execute_offline(args),
        Command::Doctor(args) => match build_tokio_runtime() {
            Ok(rt) => rt.block_on(commands::doctor::execute(args)),
            Err(err) => {
                tracing::error!(error = %err, "failed to initialize Tokio runtime");
                ExitCode::FAILURE
            }
        },
        Command::Run(args) => match build_tokio_runtime() {
            Ok(rt) => rt.block_on(commands::run::execute(args)),
            Err(err) => {
                tracing::error!(error = %err, "failed to initialize Tokio runtime");
                ExitCode::FAILURE
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use config::AppTomlConfig;

    #[test]
    fn cli_subcommands_and_example_toml_parse() -> Result<(), Box<dyn std::error::Error>> {
        for sub in ["setup", "doctor", "run"] {
            let parsed = Cli::try_parse_from(["nebulosa", sub])?;
            assert!(matches!(
                (sub, parsed.command),
                ("setup", Command::Setup)
                    | ("doctor", Command::Doctor(_))
                    | ("run", Command::Run(_))
            ));
        }

        let strict_doc = Cli::try_parse_from(["nebulosa", "doctor", "--strict"])?;
        assert!(matches!(
            strict_doc.command,
            Command::Doctor(DoctorArgs {
                strict: true,
                live: false
            })
        ));

        let live_doc = Cli::try_parse_from(["nebulosa", "doctor", "--live"])?;
        assert!(matches!(
            live_doc.command,
            Command::Doctor(DoctorArgs {
                strict: false,
                live: true
            })
        ));

        let strict_live_doc = Cli::try_parse_from(["nebulosa", "doctor", "--strict", "--live"])?;
        assert!(matches!(
            strict_live_doc.command,
            Command::Doctor(DoctorArgs {
                strict: true,
                live: true
            })
        ));

        let example = include_str!("../../../nebulosa.example.toml");
        let cfg: AppTomlConfig = toml::from_str(example)?;
        assert_eq!(cfg.runtime.default_locale, "es");
        assert!(cfg.database.supabase_max_connections <= nebulosa_db::MAX_SUPABASE_CONNECTIONS);
        assert!(cfg.render.max_concurrent_renders >= 1);
        assert!(cfg.render.animation_fps > 0);
        Ok(())
    }
}
