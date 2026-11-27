//! `nebulosa doctor` diagnostics for env, config, Turso path, Supabase URI,
//! Nebulosa-Assets, and 4-locale Fluent parity.

use std::fmt::Write as _;
use std::fs::OpenOptions;
use std::io::Read;
use std::path::Path;
use std::process::ExitCode;

use clap::Args;
use nebulosa_app::Translator;
use nebulosa_db::build_pg_connect_options;
use nebulosa_domain::Locale;

use crate::commands::setup::supabase_port_guidance;
use crate::config::{LoadedRuntimeConfig, is_placeholder_secret, mask_database_url};

const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";

/// Required font asset paths relative to `NEBULOSA_ASSETS_DIR`.
pub const REQUIRED_FONT_ASSETS: [&str; 6] = [
    "assets/fonts/Inter-Regular.ttf",
    "assets/fonts/Inter-SemiBold.ttf",
    "assets/fonts/Inter-Bold.ttf",
    "assets/fonts/NotoSansJP-Regular.woff2",
    "assets/fonts/NotoSansSC-Regular.woff2",
    "assets/fonts/Twemoji.Mozilla.ttf",
];

/// Required visual image asset paths relative to `NEBULOSA_ASSETS_DIR`.
pub const REQUIRED_IMAGE_ASSETS: [&str; 10] = [
    "assets/images/banana.webp",
    "assets/images/banana/banana_01.webp",
    "assets/images/banana/banana_02.webp",
    "assets/images/banana/banana_03.webp",
    "assets/images/banana/banana_04.webp",
    "assets/images/banana/banana_05.webp",
    "assets/images/banana/dorada.webp",
    "logo/Nebulosa-4x4-512.webp",
    "logo/Nebulosa-4x4-transparent.png",
    "logo/Nebulosa-Banner-optimized.webp",
];

/// Arguments for `nebulosa doctor`.
#[derive(Debug, Clone, Copy, Default, Args)]
pub struct DoctorArgs {
    /// Treat warnings (such as missing live Discord token or :5432 pooler port) as failures.
    #[arg(long)]
    pub strict: bool,
}

/// Severity status of a single diagnostic check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    /// Check passed cleanly.
    Ok,
    /// Non-fatal observation or degraded fallback mode.
    Warn,
    /// Critical prerequisite failure.
    Fail,
}

impl CheckStatus {
    const fn badge(self) -> &'static str {
        match self {
            Self::Ok => "[OK]",
            Self::Warn => "[WARN]",
            Self::Fail => "[FAIL]",
        }
    }
}

/// Individual diagnostic check output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticItem {
    /// Subsystem label.
    pub check: &'static str,
    /// Outcome status.
    pub status: CheckStatus,
    /// Human-readable summary (always secret-masked).
    pub message: String,
    /// Optional remediation hint.
    pub hint: Option<String>,
}

/// Aggregated report produced by `nebulosa doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticReport {
    /// Ordered list of subsystem checks.
    pub items: Vec<DiagnosticItem>,
}

impl DiagnosticReport {
    /// Returns `true` when any item failed (or warned under `strict` mode).
    #[must_use]
    pub fn has_failures(&self, strict: bool) -> bool {
        self.items.iter().any(|item| match item.status {
            CheckStatus::Fail => true,
            CheckStatus::Warn => strict,
            CheckStatus::Ok => false,
        })
    }

    /// Formats a clean terminal report.
    #[must_use]
    pub fn format_summary(&self) -> String {
        let mut out = String::from("Nebulosa Telemetry & Diagnostics\n");
        for item in &self.items {
            let _ = writeln!(
                out,
                "{} {}: {}",
                item.status.badge(),
                item.check,
                item.message
            );
            if let Some(hint) = &item.hint {
                let _ = writeln!(out, "       hint: {hint}");
            }
        }
        out
    }
}

/// Pluggable local Turso database probe boundary (filesystem rw in T6; live engine in T7).
pub trait TursoLocalProbe {
    /// Verifies that `db_path` can be opened/written and has a valid header if populated.
    ///
    /// # Errors
    ///
    /// Returns a human-readable error message when access or header validation fails.
    fn check_local_rw(&self, db_path: &Path) -> Result<String, String>;
}

/// Filesystem and SQLite-header local DB probe preserving `nebulosa-db` hexagonal isolation.
#[derive(Debug, Clone, Copy, Default)]
pub struct FilesystemTursoProbe;

impl TursoLocalProbe for FilesystemTursoProbe {
    fn check_local_rw(&self, db_path: &Path) -> Result<String, String> {
        if db_path.as_os_str().is_empty() {
            return Err("TURSO_DB_PATH is empty".to_owned());
        }
        if let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|err| {
                format!(
                    "cannot create Turso DB parent directory '{}': {err}",
                    parent.display()
                )
            })?;
        }

        if db_path.exists() {
            let mut file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(db_path)
                .map_err(|err| {
                    format!("cannot open '{}' for read/write: {err}", db_path.display())
                })?;
            let metadata = file
                .metadata()
                .map_err(|err| format!("failed to stat '{}': {err}", db_path.display()))?;
            let len = metadata.len();
            if len > 0 {
                if len < 16 {
                    return Err(format!(
                        "'{}' is truncated ({len} bytes < 16-byte SQLite header)",
                        db_path.display()
                    ));
                }
                let mut header = [0_u8; 16];
                file.read_exact(&mut header).map_err(|err| {
                    format!(
                        "failed reading SQLite header from '{}': {err}",
                        db_path.display()
                    )
                })?;
                if &header != SQLITE_HEADER {
                    return Err(format!(
                        "'{}' does not start with valid SQLite magic header",
                        db_path.display()
                    ));
                }
            }
            Ok(format!(
                "existing database '{}' is readable/writable ({len} bytes)",
                db_path.display()
            ))
        } else {
            let parent = db_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            let probe_path = parent.join(format!(".nebulosa-rw-probe-{}", std::process::id()));
            {
                let _probe = OpenOptions::new()
                    .create(true)
                    .truncate(true)
                    .write(true)
                    .open(&probe_path)
                    .map_err(|err| {
                        format!(
                            "parent directory '{}' is not writable for Turso DB: {err}",
                            parent.display()
                        )
                    })?;
            }
            let _ = std::fs::remove_file(&probe_path);
            Ok(format!(
                "ready to initialize Turso DB at '{}' (parent directory writable)",
                db_path.display()
            ))
        }
    }
}

/// Runs all local and configuration diagnostics against `cfg` using [`FilesystemTursoProbe`].
#[must_use]
pub fn run_diagnostics(cfg: &LoadedRuntimeConfig) -> DiagnosticReport {
    run_diagnostics_with_probe(cfg, &FilesystemTursoProbe)
}

/// Runs diagnostics with an injectable [`TursoLocalProbe`].
#[must_use]
pub fn run_diagnostics_with_probe(
    cfg: &LoadedRuntimeConfig,
    turso_probe: &dyn TursoLocalProbe,
) -> DiagnosticReport {
    let items = vec![
        check_runtime_env(cfg),
        check_discord_credentials(cfg),
        check_toml_config(cfg),
        check_turso_db(cfg, turso_probe),
        check_supabase_uri(cfg),
        check_assets(&cfg.assets_dir),
        check_fluent_parity(),
    ];

    DiagnosticReport { items }
}

fn check_runtime_env(cfg: &LoadedRuntimeConfig) -> DiagnosticItem {
    let env_note = if cfg.env_file_exists {
        format!("loaded {}", cfg.env_path.display())
    } else {
        format!(
            "no {} (using process env / defaults)",
            cfg.env_path.display()
        )
    };
    let layout = if cfg.is_pterodactyl {
        "Pterodactyl /home/container"
    } else {
        "standard workspace"
    };
    DiagnosticItem {
        check: "Environment",
        status: CheckStatus::Ok,
        message: format!("{layout}; {env_note}; RUST_LOG={}", cfg.rust_log),
        hint: None,
    }
}

fn check_discord_credentials(cfg: &LoadedRuntimeConfig) -> DiagnosticItem {
    let token_status = match &cfg.discord_token {
        Some(tok) if !is_placeholder_secret(tok.expose()) => Some(tok.masked_preview()),
        _ => None,
    };
    let app_id_status = match &cfg.discord_application_id {
        Some(raw) if !raw.trim().is_empty() => match cfg.parsed_application_id() {
            Some(id) => Ok(Some(id)),
            None => Err(raw.trim().to_owned()),
        },
        _ => Ok(None),
    };

    match (token_status, app_id_status) {
        (_, Err(bad_id)) => DiagnosticItem {
            check: "Discord Credentials",
            status: CheckStatus::Fail,
            message: format!("invalid DISCORD_APPLICATION_ID '{bad_id}'"),
            hint: Some("Set DISCORD_APPLICATION_ID to a non-zero numeric Discord snowflake.".to_owned()),
        },
        (Some(masked_tok), Ok(Some(app_id))) => DiagnosticItem {
            check: "Discord Credentials",
            status: CheckStatus::Ok,
            message: format!("token={masked_tok}, application_id={app_id}"),
            hint: None,
        },
        (tok_opt, Ok(id_opt)) => DiagnosticItem {
            check: "Discord Credentials",
            status: CheckStatus::Warn,
            message: format!(
                "token={}, application_id={}",
                tok_opt.unwrap_or_else(|| "missing/placeholder".to_owned()),
                id_opt.map_or_else(|| "missing".to_owned(), |id| id.to_string())
            ),
            hint: Some("Run `nebulosa setup` or provide DISCORD_TOKEN and DISCORD_APPLICATION_ID in env before `nebulosa run`.".to_owned()),
        },
    }
}

fn check_toml_config(cfg: &LoadedRuntimeConfig) -> DiagnosticItem {
    match cfg.toml.validate() {
        Ok(locale) => DiagnosticItem {
            check: "Config (TOML)",
            status: CheckStatus::Ok,
            message: format!(
                "{} ({}), locale={}, pg_pool<={}, renders={}",
                cfg.config_path.display(),
                if cfg.toml_file_exists {
                    "on disk"
                } else {
                    "defaults"
                },
                locale,
                cfg.toml.database.supabase_max_connections,
                cfg.toml.render.max_concurrent_renders,
            ),
            hint: None,
        },
        Err(err) => DiagnosticItem {
            check: "Config (TOML)",
            status: CheckStatus::Fail,
            message: err.to_string(),
            hint: Some(
                "Fix invalid fields in nebulosa.toml or regenerate via `nebulosa setup`."
                    .to_owned(),
            ),
        },
    }
}

fn check_turso_db(cfg: &LoadedRuntimeConfig, probe: &dyn TursoLocalProbe) -> DiagnosticItem {
    match probe.check_local_rw(&cfg.turso_db_path) {
        Ok(msg) => DiagnosticItem {
            check: "Turso Local DB",
            status: CheckStatus::Ok,
            message: msg,
            hint: None,
        },
        Err(err) => DiagnosticItem {
            check: "Turso Local DB",
            status: CheckStatus::Fail,
            message: err,
            hint: Some("Check TURSO_DB_PATH permissions or persistent volume mount.".to_owned()),
        },
    }
}

fn check_supabase_uri(cfg: &LoadedRuntimeConfig) -> DiagnosticItem {
    let Some(ref raw_url) = cfg.supabase_database_url else {
        return DiagnosticItem {
            check: "Supabase Postgres URI",
            status: CheckStatus::Warn,
            message: "not configured (local Turso-only mode)".to_owned(),
            hint: Some(
                "Set SUPABASE_DATABASE_URL (Supavisor :6543) to enable cloud outbox sync."
                    .to_owned(),
            ),
        };
    };

    let masked = mask_database_url(raw_url.expose());
    match build_pg_connect_options(raw_url.expose()) {
        Ok(opts) => {
            if let Some(port_hint) = supabase_port_guidance(raw_url.expose()) {
                DiagnosticItem {
                    check: "Supabase Postgres URI",
                    status: CheckStatus::Warn,
                    message: format!("valid URI on port :{} ({masked})", opts.get_port()),
                    hint: Some(port_hint.to_owned()),
                }
            } else {
                DiagnosticItem {
                    check: "Supabase Postgres URI",
                    status: CheckStatus::Ok,
                    message: format!(
                        "valid URI on port :{} ({masked}; statement_cache_capacity=0)",
                        opts.get_port()
                    ),
                    hint: None,
                }
            }
        }
        Err(err) => DiagnosticItem {
            check: "Supabase Postgres URI",
            status: CheckStatus::Fail,
            message: format!("invalid Postgres URI ({masked}): {err}"),
            hint: Some(
                "Use postgresql://postgres.<ref>:<password>@aws-0-<region>.pooler.supabase.com:6543/postgres?sslmode=require"
                    .to_owned(),
            ),
        },
    }
}

fn check_assets(assets_dir: &Path) -> DiagnosticItem {
    let required: Vec<&str> = REQUIRED_FONT_ASSETS
        .iter()
        .chain(REQUIRED_IMAGE_ASSETS.iter())
        .copied()
        .collect();
    let total = required.len();
    let mut missing = Vec::new();

    for rel in required {
        let full = assets_dir.join(rel);
        let ok = std::fs::metadata(&full).is_ok_and(|meta| meta.is_file() && meta.len() > 0);
        if !ok {
            missing.push(rel);
        }
    }

    if missing.is_empty() {
        DiagnosticItem {
            check: "Nebulosa-Assets",
            status: CheckStatus::Ok,
            message: format!(
                "{total}/{total} fonts & visual assets verified in '{}'",
                assets_dir.display()
            ),
            hint: None,
        }
    } else {
        DiagnosticItem {
            check: "Nebulosa-Assets",
            status: CheckStatus::Fail,
            message: format!(
                "missing or empty {} of {total} assets in '{}': {}",
                missing.len(),
                assets_dir.display(),
                missing.join(", ")
            ),
            hint: Some("Verify NEBULOSA_ASSETS_DIR points to Nebulosa-Assets with all fonts and banana/logo assets.".to_owned()),
        }
    }
}

fn check_fluent_parity() -> DiagnosticItem {
    let translator = match Translator::new() {
        Ok(t) => t,
        Err(err) => {
            return DiagnosticItem {
                check: "Fluent i18n Parity",
                status: CheckStatus::Fail,
                message: err.to_string(),
                hint: Some("Inspect locales/{es,en,ja,zh-CN}/main.ftl syntax.".to_owned()),
            };
        }
    };

    if let Err(err) = translator.verify_key_parity() {
        return DiagnosticItem {
            check: "Fluent i18n Parity",
            status: CheckStatus::Fail,
            message: err.to_string(),
            hint: Some("Ensure 100% key parity across es, en, ja, zh-CN and disable directional isolating.".to_owned()),
        };
    }

    let key_count = translator
        .keys_for_locale(Locale::Es)
        .map_or(0, std::collections::BTreeSet::len);
    DiagnosticItem {
        check: "Fluent i18n Parity",
        status: CheckStatus::Ok,
        message: format!(
            "4/4 locales (es, en, ja, zh-CN) verified: {key_count} keys each, 0 isolate glyphs"
        ),
        hint: None,
    }
}

/// Executes `nebulosa doctor` and returns an appropriate [`ExitCode`].
#[must_use]
pub fn execute(args: DoctorArgs) -> ExitCode {
    let cfg = match LoadedRuntimeConfig::load_from_process() {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("[FAIL] Configuration load failed: {err}");
            return ExitCode::FAILURE;
        }
    };
    let report = run_diagnostics(&cfg);
    println!("{}", report.format_summary());
    if report.has_failures(args.strict) {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::config::{AppTomlConfig, LoadedRuntimeConfig, SecretString};

    use super::*;

    #[test]
    fn doctor_detects_missing_assets_bad_sqlite_and_passes_valid_workspace()
    -> Result<(), Box<dyn std::error::Error>> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("nebulosa_doctor_test_{nanos}"));
        std::fs::create_dir_all(&dir)?;

        let bad_db = dir.join("corrupt.db");
        std::fs::write(&bad_db, b"not-a-sqlite-header-at-all")?;

        let cfg = LoadedRuntimeConfig {
            env_path: dir.join(".env"),
            env_file_exists: false,
            config_path: dir.join("nebulosa.toml"),
            toml_file_exists: false,
            discord_token: Some(SecretString::new("valid-token-example-9999".to_owned())),
            discord_application_id: Some("123456789012345678".to_owned()),
            dev_guild_id: None,
            turso_db_path: bad_db,
            supabase_database_url: Some(SecretString::new(
                "postgresql://postgres:secretpw@db.ref.supabase.co:5432/postgres".to_owned(),
            )),
            assets_dir: dir.join("missing-assets"),
            rust_log: "info".to_owned(),
            is_pterodactyl: false,
            toml: AppTomlConfig::default(),
        };

        let bad_report = run_diagnostics(&cfg);
        assert!(bad_report.has_failures(false));
        let rendered = bad_report.format_summary();
        assert!(!rendered.contains("secretpw"));
        assert!(!rendered.contains("valid-token-example-9999"));
        assert!(rendered.contains("6543"));

        let good_cfg = LoadedRuntimeConfig {
            turso_db_path: dir.join("fresh/nebulosa.db"),
            assets_dir: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../Nebulosa-Assets"),
            supabase_database_url: Some(SecretString::new(
                "postgresql://postgres:secretpw@aws-0-us.pooler.supabase.com:6543/postgres"
                    .to_owned(),
            )),
            ..cfg
        };
        let good_report = run_diagnostics(&good_cfg);
        assert!(!good_report.has_failures(false));
        assert!(!good_report.has_failures(true));

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
