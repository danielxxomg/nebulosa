//! Runtime environment (`.env` + process env), TOML config, secret redaction,
//! and Pterodactyl path defaults.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};

use nebulosa_db::{DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES, DbConfig, MAX_SUPABASE_CONNECTIONS};
use nebulosa_domain::{GuildId, Locale};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// CLI configuration, setup, and diagnostic errors.
#[derive(Debug, Error)]
pub enum CliError {
    /// Filesystem IO error.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// TOML serialization or deserialization failure.
    #[error("toml error: {0}")]
    Toml(String),
    /// Configuration or environment validation error.
    #[error("config error: {0}")]
    Config(String),
    /// Interactive prompt cancelled or failed.
    #[error("setup prompt error: {0}")]
    Prompt(String),
    /// Application-layer error.
    #[error(transparent)]
    App(#[from] nebulosa_app::AppError),
    /// Domain validation error.
    #[error(transparent)]
    Domain(#[from] nebulosa_domain::DomainError),
    /// Runtime preflight check failed.
    #[error("startup diagnostics failed: {0}")]
    PreflightFailed(String),
}

/// Secret wrapper that redacts its contents in both `Debug` and `Display`.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    /// Wraps a secret string.
    #[must_use]
    pub const fn new(raw: String) -> Self {
        Self(raw)
    }

    /// Exposes the underlying secret value solely for authorized sinks (env write / DB connect).
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Returns a safely masked preview (`abc***xyz`) without revealing the full secret.
    #[must_use]
    pub fn masked_preview(&self) -> String {
        let trimmed = self.0.trim();
        if trimmed.is_empty() {
            return "(empty)".to_owned();
        }
        let chars: Vec<char> = trimmed.chars().collect();
        if chars.len() <= 8 {
            return "***".to_owned();
        }
        let prefix: String = chars[..3].iter().collect();
        let suffix: String = chars[chars.len() - 3..].iter().collect();
        format!("{prefix}***{suffix}")
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Masks credentials inside a Postgres connection URI (`postgresql://user:***@host:port/db`).
#[must_use]
pub fn mask_database_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return "[REDACTED_URL]".to_owned();
    };
    let (authority, path_suffix) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    let Some((userinfo, hostpart)) = authority.rsplit_once('@') else {
        return trimmed.to_owned();
    };
    let masked_userinfo = match userinfo.split_once(':') {
        Some((user, _pass)) => format!("{user}:***"),
        None => userinfo.to_owned(),
    };
    format!("{scheme}://{masked_userinfo}@{hostpart}{path_suffix}")
}

/// Returns `true` when a secret value is empty or still equals an example placeholder.
#[must_use]
pub fn is_placeholder_secret(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.is_empty() || trimmed.starts_with("replace-with")
}

/// Environment-aware filesystem paths (supporting local dev and Pterodactyl `/home/container`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimePaths {
    /// Path to `.env` file.
    pub env_path: PathBuf,
    /// Path to `nebulosa.toml`.
    pub config_path: PathBuf,
    /// Path to local Turso database file.
    pub turso_db_path: PathBuf,
    /// Path to `Nebulosa-Assets` directory.
    pub assets_dir: PathBuf,
    /// Whether `/home/container` Pterodactyl layout was detected.
    pub is_pterodactyl: bool,
}

impl RuntimePaths {
    /// Computes default paths for local or Pterodactyl container environments.
    #[must_use]
    pub fn detect(is_pterodactyl: bool) -> Self {
        if is_pterodactyl {
            Self {
                env_path: PathBuf::from("/home/container/.env"),
                config_path: PathBuf::from("/home/container/nebulosa.toml"),
                turso_db_path: PathBuf::from("/home/container/data/nebulosa.db"),
                assets_dir: PathBuf::from("/home/container/Nebulosa-Assets"),
                is_pterodactyl: true,
            }
        } else {
            Self {
                env_path: PathBuf::from(".env"),
                config_path: PathBuf::from("nebulosa.toml"),
                turso_db_path: PathBuf::from("./data/nebulosa.db"),
                assets_dir: PathBuf::from("./Nebulosa-Assets"),
                is_pterodactyl: false,
            }
        }
    }

    /// Detects paths using `/home/container` presence on the host filesystem.
    #[must_use]
    pub fn detect_system() -> Self {
        Self::detect(Path::new("/home/container").is_dir())
    }
}

/// Parses `.env` content into key/value pairs without mutating process environment.
#[must_use]
pub fn parse_dotenv(content: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for raw_line in content.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let body = trimmed.strip_prefix("export ").unwrap_or(trimmed).trim();
        let Some((raw_key, raw_val)) = body.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        if key.is_empty() {
            continue;
        }
        let val = parse_env_value(raw_val.trim());
        map.insert(key.to_owned(), val);
    }
    map
}

fn parse_env_value(raw: &str) -> String {
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        let inner = &raw[1..raw.len() - 1];
        return inner
            .replace("\\n", "\n")
            .replace("\\\"", "\"")
            .replace("\\\\", "\\");
    }
    if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
        return raw[1..raw.len() - 1].to_owned();
    }
    match raw.split_once(" #") {
        Some((before, _)) => before.trim_end().to_owned(),
        None => raw.to_owned(),
    }
}

fn format_env_value(val: &str) -> String {
    let needs_quotes = val.is_empty()
        || val.contains(char::is_whitespace)
        || val.contains('#')
        || val.contains('"')
        || val.contains('\'');
    if needs_quotes {
        let escaped = val
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n");
        format!("\"{escaped}\"")
    } else {
        val.to_owned()
    }
}

/// Merges `updates` into `existing` `.env` content, preserving unrelated keys and comments.
#[must_use]
pub fn upsert_dotenv_content(existing: &str, updates: &[(&str, &str)]) -> String {
    let update_map: BTreeMap<&str, &str> = updates.iter().copied().collect();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut lines = Vec::new();

    for raw_line in existing.lines() {
        let trimmed = raw_line.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            let (prefix, body) = match trimmed.strip_prefix("export ") {
                Some(rest) => ("export ", rest.trim()),
                None => ("", trimmed),
            };
            if let Some((raw_key, _)) = body.split_once('=') {
                let key = raw_key.trim();
                if let Some(new_val) = update_map.get(key) {
                    seen.insert(key);
                    lines.push(format!("{prefix}{key}={}", format_env_value(new_val)));
                    continue;
                }
            }
        }
        lines.push(raw_line.to_owned());
    }

    for &(key, val) in updates {
        if seen.insert(key) {
            lines.push(format!("{key}={}", format_env_value(val)));
        }
    }

    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Writes `.env` safely while preserving existing keys and enforcing `0o600` Unix permissions
/// atomically before any secret bytes touch the final path.
///
/// # Errors
///
/// Returns [`CliError::Io`] if directory creation, file write, permission setup, or rename fails.
pub fn write_env_file(path: &Path, updates: &[(&str, &str)]) -> Result<(), CliError> {
    let existing = if path.exists() {
        std::fs::read_to_string(path)?
    } else {
        String::new()
    };
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let next = upsert_dotenv_content(&existing, updates);
    let tmp_name = format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("nebulosa-env"),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);

    let write_res = (|| -> std::io::Result<()> {
        use std::io::Write as _;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path)?;
        file.write_all(next.as_bytes())?;
        file.sync_all()?;
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::rename(&tmp_path, path)?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(CliError::Io(err));
    }
    Ok(())
}

/// Runtime settings stored in `nebulosa.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppTomlConfig {
    /// General runtime settings.
    pub runtime: RuntimeTomlConfig,
    /// Dual-database synchronization bounds.
    pub database: DatabaseTomlConfig,
    /// Card renderer concurrency & animation settings.
    pub render: RenderTomlConfig,
    /// Data retention windows in days.
    pub retention_days: RetentionTomlConfig,
}

impl Default for AppTomlConfig {
    fn default() -> Self {
        Self {
            runtime: RuntimeTomlConfig {
                default_locale: Locale::Es.as_tag().to_owned(),
            },
            database: DatabaseTomlConfig {
                supabase_max_connections: MAX_SUPABASE_CONNECTIONS,
                outbox_batch_size: 100,
                keepalive_interval_secs: 14_400,
                transcript_sync_max_bytes: DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES,
            },
            render: RenderTomlConfig {
                max_concurrent_renders: 2,
                animation_fps: 24,
            },
            retention_days: RetentionTomlConfig {
                transcripts: 90,
                infractions: 365,
                audit_logs: 90,
            },
        }
    }
}

impl AppTomlConfig {
    /// Validates `nebulosa.toml` invariants including Supavisor connection ceiling.
    ///
    /// # Errors
    ///
    /// Returns [`CliError::Config`] or [`CliError::Domain`] when bounds fail.
    pub fn validate(&self) -> Result<Locale, CliError> {
        let locale = Locale::from_discord_tag(&self.runtime.default_locale)?;
        let db_cfg = DbConfig {
            turso_path: PathBuf::from("validate.db"),
            supabase_url: None,
            supabase_max_connections: self.database.supabase_max_connections,
            transcript_sync_max_bytes: self.database.transcript_sync_max_bytes,
        };
        db_cfg
            .validate()
            .map_err(|err| CliError::Config(err.to_string()))?;

        if self.database.outbox_batch_size == 0 || self.database.keepalive_interval_secs == 0 {
            return Err(CliError::Config(
                "outbox_batch_size and keepalive_interval_secs must be >= 1".to_owned(),
            ));
        }
        if self.render.max_concurrent_renders == 0 || self.render.animation_fps == 0 {
            return Err(CliError::Config(
                "max_concurrent_renders and animation_fps must be >= 1".to_owned(),
            ));
        }
        if self.retention_days.transcripts == 0
            || self.retention_days.infractions == 0
            || self.retention_days.audit_logs == 0
        {
            return Err(CliError::Config(
                "retention_days values must all be >= 1".to_owned(),
            ));
        }
        Ok(locale)
    }
}

/// `[runtime]` section of `nebulosa.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeTomlConfig {
    /// Default bot locale tag (`es`, `en`, `ja`, `zh-CN`).
    pub default_locale: String,
}

/// `[database]` section of `nebulosa.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseTomlConfig {
    /// Maximum Postgres connections (`1..=5`).
    pub supabase_max_connections: u32,
    /// Outbox drain batch size.
    pub outbox_batch_size: u32,
    /// Keepalive ping interval in seconds.
    pub keepalive_interval_secs: u64,
    /// Maximum `html_gzip` transcript payload size mirrored to Supabase `BYTEA` (`0` = metadata only).
    #[serde(default = "default_transcript_sync_max_bytes")]
    pub transcript_sync_max_bytes: usize,
}

const fn default_transcript_sync_max_bytes() -> usize {
    DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES
}

/// `[render]` section of `nebulosa.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderTomlConfig {
    /// Semaphore permit limit (`1..=2` recommended on Pterodactyl).
    pub max_concurrent_renders: usize,
    /// Animated WebP target FPS.
    pub animation_fps: u32,
}

/// `[retention_days]` section of `nebulosa.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionTomlConfig {
    /// Transcript retention days (`90`).
    pub transcripts: u32,
    /// Infraction retention days (`365`).
    pub infractions: u32,
    /// Audit log retention days (`90`).
    pub audit_logs: u32,
}

/// Resolved runtime configuration merging `.env`, process environment overrides,
/// and `nebulosa.toml`, with secrets redacted in `Debug`.
#[derive(Clone)]
pub struct LoadedRuntimeConfig {
    /// Path to `.env` inspected.
    pub env_path: PathBuf,
    /// Whether `.env` existed on disk.
    pub env_file_exists: bool,
    /// Path to `nebulosa.toml` inspected.
    pub config_path: PathBuf,
    /// Whether `nebulosa.toml` existed on disk.
    pub toml_file_exists: bool,
    /// Optional Discord bot token.
    pub discord_token: Option<SecretString>,
    /// Optional raw Discord application ID string.
    pub discord_application_id: Option<String>,
    /// Optional development guild snowflake for guild-scoped command sync (`DEV_GUILD_ID`).
    pub dev_guild_id: Option<String>,
    /// Local Turso `SQLite` file path.
    pub turso_db_path: PathBuf,
    /// Optional Supabase Postgres URI.
    pub supabase_database_url: Option<SecretString>,
    /// `Nebulosa-Assets` directory path.
    pub assets_dir: PathBuf,
    /// Effective `RUST_LOG` filter string.
    pub rust_log: String,
    /// Whether `/home/container` Pterodactyl layout was detected.
    pub is_pterodactyl: bool,
    /// Parsed `nebulosa.toml` configuration.
    pub toml: AppTomlConfig,
}

impl fmt::Debug for LoadedRuntimeConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadedRuntimeConfig")
            .field("env_path", &self.env_path)
            .field("env_file_exists", &self.env_file_exists)
            .field("config_path", &self.config_path)
            .field("toml_file_exists", &self.toml_file_exists)
            .field("discord_token", &self.discord_token)
            .field("discord_application_id", &self.discord_application_id)
            .field("dev_guild_id", &self.dev_guild_id)
            .field("turso_db_path", &self.turso_db_path)
            .field(
                "supabase_database_url",
                &self
                    .supabase_database_url
                    .as_ref()
                    .map(|s| mask_database_url(s.expose())),
            )
            .field("assets_dir", &self.assets_dir)
            .field("rust_log", &self.rust_log)
            .field("is_pterodactyl", &self.is_pterodactyl)
            .field("toml", &self.toml)
            .finish()
    }
}

impl LoadedRuntimeConfig {
    /// Loads configuration from `defaults.env_path` overridden by `process_env`
    /// (so Pterodactyl panel variables always take precedence over `.env`).
    ///
    /// # Errors
    ///
    /// Returns [`CliError`] if existing files cannot be read or parsed.
    pub fn load_from_sources(
        defaults: &RuntimePaths,
        process_env: &BTreeMap<String, String>,
    ) -> Result<Self, CliError> {
        let env_file_exists = defaults.env_path.is_file();
        let mut merged = if env_file_exists {
            let content = std::fs::read_to_string(&defaults.env_path)?;
            parse_dotenv(&content)
        } else {
            BTreeMap::new()
        };

        // Process environment overrides .env (Pterodactyl panel variables win).
        for (k, v) in process_env {
            merged.insert(k.clone(), v.clone());
        }

        let non_empty = |key: &str| -> Option<String> {
            merged
                .get(key)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };

        let config_path = non_empty("NEBULOSA_CONFIG_PATH")
            .map_or_else(|| defaults.config_path.clone(), PathBuf::from);
        let turso_db_path = non_empty("TURSO_DB_PATH")
            .map_or_else(|| defaults.turso_db_path.clone(), PathBuf::from);
        let assets_dir = non_empty("NEBULOSA_ASSETS_DIR")
            .map_or_else(|| defaults.assets_dir.clone(), PathBuf::from);
        let rust_log = non_empty("RUST_LOG").unwrap_or_else(|| "info,nebulosa=debug".to_owned());

        let toml_file_exists = config_path.is_file();
        let toml = if toml_file_exists {
            let raw_toml = std::fs::read_to_string(&config_path)?;
            toml::from_str::<AppTomlConfig>(&raw_toml)
                .map_err(|err| CliError::Toml(err.to_string()))?
        } else {
            AppTomlConfig::default()
        };

        Ok(Self {
            env_path: defaults.env_path.clone(),
            env_file_exists,
            config_path,
            toml_file_exists,
            discord_token: non_empty("DISCORD_TOKEN").map(SecretString::new),
            discord_application_id: non_empty("DISCORD_APPLICATION_ID"),
            dev_guild_id: non_empty("DEV_GUILD_ID"),
            turso_db_path,
            supabase_database_url: non_empty("SUPABASE_DATABASE_URL").map(SecretString::new),
            assets_dir,
            rust_log,
            is_pterodactyl: defaults.is_pterodactyl,
            toml,
        })
    }

    /// Loads configuration from system defaults and current `std::env::vars()`.
    ///
    /// # Errors
    ///
    /// Returns [`CliError`] if config files fail to parse.
    pub fn load_from_process() -> Result<Self, CliError> {
        let defaults = RuntimePaths::detect_system();
        let process_env: BTreeMap<String, String> = std::env::vars().collect();
        Self::load_from_sources(&defaults, &process_env)
    }

    /// Parses and validates `DISCORD_APPLICATION_ID` as a non-zero snowflake.
    #[must_use]
    pub fn parsed_application_id(&self) -> Option<NonZeroU64> {
        self.discord_application_id
            .as_deref()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .and_then(NonZeroU64::new)
    }

    /// Parses optional `DEV_GUILD_ID` as a [`GuildId`] snowflake.
    ///
    /// # Errors
    ///
    /// Returns [`CliError::Config`] if `DEV_GUILD_ID` is set to an invalid or zero value.
    pub fn parsed_dev_guild_id(&self) -> Result<Option<GuildId>, CliError> {
        let Some(raw) = self.dev_guild_id.as_deref() else {
            return Ok(None);
        };
        raw.trim().parse::<GuildId>().map(Some).map_err(|_| {
            CliError::Config(format!(
                "invalid DEV_GUILD_ID '{raw}': must be a non-zero numeric snowflake"
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("nebulosa_cli_cfg_{name}_{nanos}"));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn env_loader_preserves_keys_overrides_from_process_and_redacts_secrets()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = temp_dir("override");
        let env_path = dir.join(".env");
        let toml_path = dir.join("nebulosa.toml");

        std::fs::write(
            &env_path,
            "# keep comment\nCUSTOM_KEEP=preserved\nDISCORD_TOKEN=file-token-123456\nTURSO_DB_PATH=/tmp/from_file.db\n",
        )?;
        write_env_file(
            &env_path,
            &[
                ("DISCORD_TOKEN", "updated-secret-987654"),
                ("DISCORD_APPLICATION_ID", "123456789012345678"),
            ],
        )?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&env_path)?.permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let content = std::fs::read_to_string(&env_path)?;
        assert!(content.contains("# keep comment"));
        assert!(content.contains("CUSTOM_KEEP=preserved"));
        assert!(content.contains("DISCORD_TOKEN=updated-secret-987654"));

        let defaults = RuntimePaths {
            env_path: env_path.clone(),
            config_path: toml_path,
            turso_db_path: dir.join("fallback.db"),
            assets_dir: PathBuf::from("./Nebulosa-Assets"),
            is_pterodactyl: false,
        };
        let mut proc_env = BTreeMap::new();
        proc_env.insert(
            "DISCORD_TOKEN".to_owned(),
            "env-override-token-abcdef".to_owned(),
        );
        proc_env.insert(
            "SUPABASE_DATABASE_URL".to_owned(),
            "postgresql://postgres:supersecretpw@aws-0-us.pooler.supabase.com:6543/postgres"
                .to_owned(),
        );

        let loaded = LoadedRuntimeConfig::load_from_sources(&defaults, &proc_env)?;
        assert_eq!(
            loaded.discord_token.as_ref().map(SecretString::expose),
            Some("env-override-token-abcdef")
        );
        assert_eq!(loaded.turso_db_path, PathBuf::from("/tmp/from_file.db"));

        let debug_str = format!("{loaded:?}");
        assert!(!debug_str.contains("env-override-token-abcdef"));
        assert!(!debug_str.contains("supersecretpw"));
        assert!(debug_str.contains("[REDACTED]"));
        assert!(debug_str.contains(":***@"));

        let ptero = RuntimePaths::detect(true);
        assert_eq!(
            ptero.turso_db_path,
            PathBuf::from("/home/container/data/nebulosa.db")
        );
        assert_eq!(
            ptero.assets_dir,
            PathBuf::from("/home/container/Nebulosa-Assets")
        );

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn example_toml_parses_and_validates() -> Result<(), Box<dyn std::error::Error>> {
        let example = include_str!("../../../nebulosa.example.toml");
        let cfg: AppTomlConfig = toml::from_str(example)?;
        assert_eq!(cfg.validate()?, Locale::Es);
        assert!(cfg.database.supabase_max_connections <= MAX_SUPABASE_CONNECTIONS);
        Ok(())
    }
}
