//! Interactive `nebulosa setup` wizard using `inquire`.

use std::num::NonZeroU64;
use std::path::PathBuf;

use inquire::validator::Validation;
use inquire::{Confirm, Password, PasswordDisplayMode, Select, Text};
use nebulosa_db::build_pg_connect_options;
use nebulosa_domain::Locale;

use crate::config::{
    AppTomlConfig, CliError, RuntimePaths, SecretString, mask_database_url, write_env_file,
};

/// Validated answers collected by the interactive setup wizard.
#[derive(Debug, Clone)]
pub struct SetupAnswers {
    /// Discord bot token.
    pub discord_token: SecretString,
    /// Discord application ID snowflake.
    pub application_id: u64,
    /// Local Turso database file path.
    pub turso_db_path: PathBuf,
    /// Optional Supabase Postgres URI.
    pub supabase_database_url: Option<SecretString>,
    /// Path to `Nebulosa-Assets`.
    pub assets_dir: PathBuf,
    /// Default server locale.
    pub default_locale: Locale,
}

/// Validates a Discord application ID snowflake (`> 0`).
///
/// # Errors
///
/// Returns an actionable user message when parsing fails or the ID is zero.
pub fn validate_application_id(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    let parsed = trimmed
        .parse::<u64>()
        .map_err(|_| "Application ID must be a positive numeric Discord snowflake".to_owned())?;
    let non_zero = NonZeroU64::new(parsed).ok_or_else(|| {
        "Application ID cannot be 0; copy it from Discord Developer Portal".to_owned()
    })?;
    Ok(non_zero.get())
}

/// Validates an optional Supabase Postgres URL (`postgresql://...`) via `nebulosa_db`.
///
/// # Errors
///
/// Returns an actionable error string when the URL cannot be parsed.
pub fn validate_supabase_url(raw: &str) -> Result<(), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if !trimmed.starts_with("postgresql://") && !trimmed.starts_with("postgres://") {
        return Err(
            "URL must start with postgresql:// or postgres:// (use Supabase Connect -> Transaction Pooler)".to_owned(),
        );
    }
    build_pg_connect_options(trimmed)
        .map(|_| ())
        .map_err(|err| format!("Invalid Postgres URI: {err}"))
}

/// Returns an explicit Supavisor guidance message if `url` points to port `5432`
/// instead of Supavisor Transaction Pooler `:6543`.
#[must_use]
pub fn supabase_port_guidance(url: &str) -> Option<&'static str> {
    let opts = build_pg_connect_options(url.trim()).ok()?;
    if opts.get_port() == 5432 {
        Some(
            "Port :5432 detected. On Supabase Free Tier, direct :5432 is IPv6-only and Session :5432 holds scarce backend slots. Prefer Supavisor Transaction Pooler :6543 (e.g. pooler.supabase.com:6543?sslmode=require); Nebulosa configures statement_cache_capacity(0) automatically.",
        )
    } else {
        None
    }
}

/// Persists setup answers into `.env` (`0o600` Unix perms) and `nebulosa.toml`.
///
/// # Errors
///
/// Returns [`CliError`] if writing `.env` or `nebulosa.toml` fails.
pub fn apply_setup_answers(paths: &RuntimePaths, answers: &SetupAnswers) -> Result<(), CliError> {
    let app_id_str = answers.application_id.to_string();
    let turso_str = answers.turso_db_path.to_string_lossy().into_owned();
    let assets_str = answers.assets_dir.to_string_lossy().into_owned();
    let config_str = paths.config_path.to_string_lossy().into_owned();

    let mut updates = vec![
        ("DISCORD_TOKEN", answers.discord_token.expose()),
        ("DISCORD_APPLICATION_ID", app_id_str.as_str()),
        ("TURSO_DB_PATH", turso_str.as_str()),
        ("NEBULOSA_ASSETS_DIR", assets_str.as_str()),
        ("NEBULOSA_CONFIG_PATH", config_str.as_str()),
    ];
    if let Some(ref sb_url) = answers.supabase_database_url {
        updates.push(("SUPABASE_DATABASE_URL", sb_url.expose()));
    }

    write_env_file(&paths.env_path, &updates)?;

    let mut toml_cfg = if paths.config_path.is_file() {
        let raw = std::fs::read_to_string(&paths.config_path)?;
        toml::from_str::<AppTomlConfig>(&raw).map_err(|err| CliError::Toml(err.to_string()))?
    } else {
        AppTomlConfig::default()
    };
    answers
        .default_locale
        .as_tag()
        .clone_into(&mut toml_cfg.runtime.default_locale);
    toml_cfg.validate()?;

    if let Some(parent) = paths.config_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let rendered =
        toml::to_string_pretty(&toml_cfg).map_err(|err| CliError::Toml(err.to_string()))?;
    std::fs::write(&paths.config_path, rendered)?;
    Ok(())
}

/// Runs the interactive `inquire` setup wizard and persists `.env` + `nebulosa.toml`.
///
/// # Errors
///
/// Returns [`CliError`] if prompts fail or files cannot be written.
pub fn execute() -> Result<(), CliError> {
    let paths = RuntimePaths::detect_system();
    println!(
        "Nebulosa Setup Wizard ({})",
        if paths.is_pterodactyl {
            "Pterodactyl /home/container detected"
        } else {
            "local workspace"
        }
    );

    let token = Password::new("Step 1/6 · Discord Bot Token:")
        .with_display_mode(PasswordDisplayMode::Masked)
        .without_confirmation()
        .with_help_message("Copied from Discord Developer Portal -> Bot -> Reset Token")
        .with_validator(|input: &str| {
            if input.trim().is_empty() {
                Ok(Validation::Invalid("Bot token cannot be empty".into()))
            } else {
                Ok(Validation::Valid)
            }
        })
        .prompt()
        .map_err(|err| CliError::Prompt(err.to_string()))?;

    let app_id_raw = Text::new("Step 2/6 · Discord Application ID:")
        .with_help_message("Numeric snowflake ID from General Information")
        .with_validator(|input: &str| match validate_application_id(input) {
            Ok(_) => Ok(Validation::Valid),
            Err(msg) => Ok(Validation::Invalid(msg.into())),
        })
        .prompt()
        .map_err(|err| CliError::Prompt(err.to_string()))?;
    let application_id = validate_application_id(&app_id_raw).map_err(CliError::Config)?;

    let turso_default = paths.turso_db_path.to_string_lossy().into_owned();
    let turso_path_raw = Text::new("Step 3/6 · Local Turso DB Path:")
        .with_default(&turso_default)
        .with_help_message("Authoritative local SQLite file (persistent disk on Pterodactyl)")
        .prompt()
        .map_err(|err| CliError::Prompt(err.to_string()))?;

    let supabase_database_url = prompt_supabase_url()?;

    let assets_default = paths.assets_dir.to_string_lossy().into_owned();
    let assets_raw = Text::new("Step 5/6 · Nebulosa-Assets Directory:")
        .with_default(&assets_default)
        .with_help_message("Folder containing fonts/, images/banana/, and logo/")
        .prompt()
        .map_err(|err| CliError::Prompt(err.to_string()))?;

    let locale_options = [
        "es (Español)",
        "en (English)",
        "ja (日本語)",
        "zh-CN (简体中文)",
    ];
    let picked_locale = Select::new("Step 6/6 · Default Bot Locale:", locale_options.to_vec())
        .with_help_message("Used for guilds before per-server /setup language selection")
        .prompt()
        .map_err(|err| CliError::Prompt(err.to_string()))?;
    let locale_tag = picked_locale.split_whitespace().next().unwrap_or("es");
    let default_locale = Locale::from_discord_tag(locale_tag)?;

    let answers = SetupAnswers {
        discord_token: SecretString::new(token.trim().to_owned()),
        application_id,
        turso_db_path: PathBuf::from(turso_path_raw.trim()),
        supabase_database_url,
        assets_dir: PathBuf::from(assets_raw.trim()),
        default_locale,
    };

    apply_setup_answers(&paths, &answers)?;
    println!(
        "\nSaved {} (0600) and {}.\nToken: {} | Supabase: {}\nNext step: run `nebulosa doctor` to verify all systems.",
        paths.env_path.display(),
        paths.config_path.display(),
        answers.discord_token.masked_preview(),
        answers.supabase_database_url.as_ref().map_or_else(
            || "local-only".to_owned(),
            |u| mask_database_url(u.expose())
        )
    );
    Ok(())
}

fn prompt_supabase_url() -> Result<Option<SecretString>, CliError> {
    let configure_supabase = Confirm::new("Step 4/6 · Configure Supabase Postgres outbox mirror?")
        .with_default(true)
        .with_help_message("Optional cloud mirror; skip for local-only Turso mode")
        .prompt()
        .map_err(|err| CliError::Prompt(err.to_string()))?;

    if !configure_supabase {
        return Ok(None);
    }

    loop {
        let raw = Text::new("Supabase Postgres URI (Supavisor :6543 recommended):")
            .with_help_message(
                "Example: postgresql://postgres.ref:password@aws-0-region.pooler.supabase.com:6543/postgres?sslmode=require",
            )
            .with_validator(|input: &str| {
                if input.trim().is_empty() {
                    return Ok(Validation::Invalid(
                        "Enter a URI or cancel to skip".into(),
                    ));
                }
                match validate_supabase_url(input) {
                    Ok(()) => Ok(Validation::Valid),
                    Err(msg) => Ok(Validation::Invalid(msg.into())),
                }
            })
            .prompt()
            .map_err(|err| CliError::Prompt(err.to_string()))?;

        if let Some(hint) = supabase_port_guidance(&raw) {
            println!("\n[WARN] {hint}\n");
            let keep_anyway = Confirm::new("Keep this :5432 URI anyway?")
                .with_default(false)
                .prompt()
                .map_err(|err| CliError::Prompt(err.to_string()))?;
            if !keep_anyway {
                continue;
            }
        }
        return Ok(Some(SecretString::new(raw.trim().to_owned())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_validators_and_file_writer_enforce_supavisor_hint_and_perms()
    -> Result<(), Box<dyn std::error::Error>> {
        assert!(validate_application_id("0").is_err());
        assert!(validate_application_id("abc").is_err());
        assert_eq!(
            validate_application_id("123456789012345678")?,
            123_456_789_012_345_678
        );

        assert!(validate_supabase_url("not-a-url").is_err());
        validate_supabase_url(
            "postgresql://postgres.ref:pw@aws-0-us-east-1.pooler.supabase.com:6543/postgres",
        )?;

        assert!(
            supabase_port_guidance("postgresql://postgres:pw@db.ref.supabase.co:5432/postgres")
                .is_some()
        );
        assert!(
            supabase_port_guidance(
                "postgresql://postgres:pw@aws-0-us.pooler.supabase.com:6543/postgres",
            )
            .is_none()
        );

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("nebulosa_setup_test_{nanos}"));
        std::fs::create_dir_all(&dir)?;

        let paths = RuntimePaths {
            env_path: dir.join(".env"),
            config_path: dir.join("nebulosa.toml"),
            turso_db_path: dir.join("data/nebulosa.db"),
            assets_dir: dir.join("Nebulosa-Assets"),
            is_pterodactyl: false,
        };
        let answers = SetupAnswers {
            discord_token: SecretString::new("bot-token-xyz123".to_owned()),
            application_id: 123_456_789,
            turso_db_path: paths.turso_db_path.clone(),
            supabase_database_url: Some(SecretString::new(
                "postgresql://postgres:pw@aws-0-us.pooler.supabase.com:6543/postgres".to_owned(),
            )),
            assets_dir: paths.assets_dir.clone(),
            default_locale: Locale::Ja,
        };

        apply_setup_answers(&paths, &answers)?;
        assert!(paths.env_path.exists());
        assert!(paths.config_path.exists());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&paths.env_path)?.permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let toml_text = std::fs::read_to_string(&paths.config_path)?;
        assert!(toml_text.contains("default_locale = \"ja\""));

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
