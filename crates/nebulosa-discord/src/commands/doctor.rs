//! `/doctor` live guild diagnostics rendered in Components V2.

use std::fmt::Write as _;

use nebulosa_app::{FluentArgs, Translator};
use nebulosa_domain::{GuildConfig, GuildId};
use twilight_cache_inmemory::DefaultInMemoryCache;
use twilight_interactions::command::{CommandModel, CreateCommand, DescLocalizations};
use twilight_model::application::interaction::Interaction;
use twilight_model::application::interaction::message_component::MessageComponentInteractionData;
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::{ButtonStyle, SeparatorSpacingSize};
use twilight_model::guild::Permissions;
use twilight_model::http::interaction::InteractionResponse;
use twilight_util::builder::message::{
    ButtonBuilder, ContainerBuilder, SectionBuilder, SeparatorBuilder, TextDisplayBuilder,
};

use crate::commands::setup::{interaction_channel_id, resolve_guild_name, tr};
use crate::commands::{CID_DOCTOR_REFRESH, CID_SETUP_DOCTOR};
use crate::components::{
    NEBULOSA_ACCENT_COLOR, NEBULOSA_SUCCESS_ACCENT_COLOR, NEBULOSA_WARN_ACCENT_COLOR,
    truncate_chars, v2_channel_response, v2_update_response, validate_v2_components,
};
use crate::rbac::{
    BotPermissionReport, evaluate_bot_permissions, extract_actor_authority, resolve_bot_permissions,
};
use crate::{BotDependencies, DiscordError};

const fn doctor_default_permissions() -> Permissions {
    Permissions::MANAGE_GUILD
}

fn doctor_desc_localizations() -> DescLocalizations {
    DescLocalizations::new(
        "Run live guild diagnostics, module checks, and bot permission preflight",
        [
            (
                "es-ES",
                "Ejecuta diagnóstico en vivo del servidor, módulos y permisos del bot",
            ),
            (
                "es-419",
                "Ejecuta diagnóstico en vivo del servidor, módulos y permisos del bot",
            ),
            (
                "ja",
                "サーバー設定・描画エンジン・Bot権限のライブ診断を実行します",
            ),
            ("zh-CN", "运行服务器实时诊断、模块检查与机器人权限预检"),
        ],
    )
}

/// `/doctor` slash command model.
#[derive(Debug, Clone, Copy, CommandModel, CreateCommand)]
#[command(
    name = "doctor",
    desc_localizations = "doctor_desc_localizations",
    default_permissions = "doctor_default_permissions",
    contexts = "guild"
)]
pub struct DoctorCommand;

/// Executes `/doctor` after enforcing [`nebulosa_domain::authorize_setup`].
///
/// # Errors
///
/// Returns [`DiscordError`] if unauthorized or persistence lookup fails.
pub async fn handle_command(
    interaction: &Interaction,
    cache: &DefaultInMemoryCache,
    deps: &BotDependencies,
) -> Result<InteractionResponse, DiscordError> {
    let components = build_live_doctor_for_interaction(interaction, cache, deps).await?;
    v2_channel_response(components, true)
}

/// Handles `/doctor` interactive button clicks (`v2:setup:doctor` and `v2:doctor:refresh`).
///
/// # Errors
///
/// Returns [`DiscordError`] if unauthorized or persistence lookup fails.
pub async fn handle_component(
    interaction: &Interaction,
    component: &MessageComponentInteractionData,
    cache: &DefaultInMemoryCache,
    deps: &BotDependencies,
) -> Result<InteractionResponse, DiscordError> {
    let components = build_live_doctor_for_interaction(interaction, cache, deps).await?;
    if component.custom_id == CID_SETUP_DOCTOR {
        v2_channel_response(components, true)
    } else {
        v2_update_response(components)
    }
}

async fn build_live_doctor_for_interaction(
    interaction: &Interaction,
    cache: &DefaultInMemoryCache,
    deps: &BotDependencies,
) -> Result<Vec<Component>, DiscordError> {
    let tw_guild_id = interaction.guild_id.ok_or(DiscordError::GuildOnly)?;
    let guild_id = GuildId::new(tw_guild_id.get())?;
    let actor = extract_actor_authority(interaction, cache)?;
    let config = deps.guild_configs.authorize_view(&actor, guild_id).await?;
    let guild_name = resolve_guild_name(cache, tw_guild_id);

    let preflight = evaluate_bot_permissions(resolve_bot_permissions(
        Some(interaction),
        cache,
        tw_guild_id,
        interaction_channel_id(interaction),
    ));

    build_doctor_components(
        &config,
        &guild_name,
        deps.storage.backend_name(),
        deps.renderer.supports_animated_webp(),
        &preflight,
        &deps.translator,
    )
}

/// Builds and validates the Components V2 `/doctor` diagnostics container.
///
/// # Errors
///
/// Returns [`DiscordError::Validation`] if V2 limits fail.
pub fn build_doctor_components(
    config: &GuildConfig,
    guild_name: &str,
    storage_backend: &str,
    supports_animated_webp: bool,
    preflight: &BotPermissionReport,
    translator: &Translator,
) -> Result<Vec<Component>, DiscordError> {
    let loc = config.locale;
    let title = tr(
        translator,
        loc,
        "doctor-title",
        None,
        "Nebulosa Telemetry & Diagnostics",
    );
    let subtitle = tr(
        translator,
        loc,
        "doctor-subtitle",
        None,
        "Live server telemetry, storage status, renderer status, and permission preflight.",
    );

    let safe_guild = truncate_chars(guild_name, 100);
    let issues_count = count_module_warnings(config).saturating_add(preflight.missing_count());
    let telemetry_block = format_doctor_telemetry(
        config,
        &safe_guild,
        storage_backend,
        supports_animated_webp,
        issues_count,
        translator,
    );
    let perms_block = format_doctor_permissions(loc, preflight, translator);

    let accent = if issues_count == 0 {
        NEBULOSA_SUCCESS_ACCENT_COLOR
    } else if preflight.missing_count() > 0 {
        NEBULOSA_WARN_ACCENT_COLOR
    } else {
        NEBULOSA_ACCENT_COLOR
    };

    let header = SectionBuilder::new(
        ButtonBuilder::new(ButtonStyle::Secondary)
            .custom_id(CID_DOCTOR_REFRESH)
            .label(truncate_chars(
                &tr(translator, loc, "setup-btn-refresh", None, "Refresh"),
                80,
            ))
            .build(),
    )
    .component(
        TextDisplayBuilder::new(truncate_chars(&format!("## {title}\n{subtitle}"), 2_000)).build(),
    )
    .build();

    let container = ContainerBuilder::new()
        .accent_color(Some(accent))
        .component(header)
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        )
        .component(TextDisplayBuilder::new(truncate_chars(&telemetry_block, 2_000)).build())
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        )
        .component(TextDisplayBuilder::new(truncate_chars(&perms_block, 2_000)).build())
        .build();

    let components = vec![Component::Container(container)];
    validate_v2_components(&components)?;
    Ok(components)
}

fn format_doctor_telemetry(
    config: &GuildConfig,
    guild_name: &str,
    storage_backend: &str,
    supports_animated_webp: bool,
    issues_count: usize,
    translator: &Translator,
) -> String {
    let loc = config.locale;
    let summary_line = if issues_count == 0 {
        tr(
            translator,
            loc,
            "doctor-all-ok",
            None,
            "All Nebulosa subsystems are online and calibrated.",
        )
    } else {
        let mut args = FluentArgs::new();
        args.set("count", issues_count);
        tr(
            translator,
            loc,
            "doctor-issues-found",
            Some(&args),
            &format!("Found {issues_count} diagnostic observations."),
        )
    };

    let renderer_status = if supports_animated_webp {
        tr(
            translator,
            loc,
            "doctor-renderer-webp",
            None,
            "Animated WebP (PNG fallback ready)",
        )
    } else {
        tr(
            translator,
            loc,
            "doctor-renderer-png",
            None,
            "Static PNG fallback",
        )
    };

    let mut telemetry_block = String::new();
    let _ = writeln!(telemetry_block, "**{guild_name}** — {summary_line}\n");
    let _ = writeln!(
        telemetry_block,
        "• **{}:** `{}`",
        tr(
            translator,
            loc,
            "doctor-field-locale",
            None,
            "Active Locale"
        ),
        config.locale.as_tag()
    );
    let _ = writeln!(
        telemetry_block,
        "• **{}:** `{storage_backend}`",
        tr(translator, loc, "doctor-field-db", None, "Storage Backend"),
    );
    let _ = writeln!(
        telemetry_block,
        "• **{}:** {renderer_status}",
        tr(
            translator,
            loc,
            "doctor-field-renderer",
            None,
            "Visual Renderer",
        ),
    );
    format_doctor_modules(&mut telemetry_block, config, translator);
    telemetry_block
}

fn format_doctor_modules(
    telemetry_block: &mut String,
    config: &GuildConfig,
    translator: &Translator,
) {
    let loc = config.locale;
    let unset = tr(translator, loc, "setup-status-unset", None, "Not set");
    let enabled = tr(translator, loc, "setup-status-enabled", None, "Enabled");
    let disabled = tr(translator, loc, "setup-status-disabled", None, "Disabled");
    let flag = |on: bool| if on { &enabled } else { &disabled };

    let _ = writeln!(
        telemetry_block,
        "\n**{}**",
        tr(
            translator,
            loc,
            "doctor-field-modules",
            None,
            "Guild Modules"
        ),
    );
    let _ = writeln!(
        telemetry_block,
        "{} **{}:** {}",
        if config.moderator_role_id.is_some() {
            "✅"
        } else {
            "⚠️"
        },
        tr(
            translator,
            loc,
            "setup-field-mod-role",
            None,
            "Moderator Role"
        ),
        config
            .moderator_role_id
            .map_or_else(|| unset.clone(), |r| format!("<@&{}>", r.get()))
    );
    let _ = writeln!(
        telemetry_block,
        "{} **{}:** {}",
        if config.audit_log_channel_id.is_some() {
            "✅"
        } else {
            "⚠️"
        },
        tr(
            translator,
            loc,
            "setup-field-audit-channel",
            None,
            "Audit Channel",
        ),
        config
            .audit_log_channel_id
            .map_or(unset, |c| format!("<#{}>", c.get()))
    );
    let _ = write!(
        telemetry_block,
        "• **{}:** {} | **{}:** {} | **{}:** {} | **{}:** {}d / {} coins",
        tr(translator, loc, "setup-field-welcome", None, "Welcome"),
        flag(config.welcome.enabled),
        tr(translator, loc, "setup-field-goodbye", None, "Goodbye"),
        flag(config.goodbye.enabled),
        tr(translator, loc, "setup-field-xp", None, "XP & Levels"),
        flag(config.xp.enabled),
        tr(translator, loc, "setup-field-tickets", None, "Tickets"),
        config.tickets.retention_days,
        config.daily_base_coins
    );
}

fn format_doctor_permissions(
    loc: nebulosa_domain::Locale,
    preflight: &BotPermissionReport,
    translator: &Translator,
) -> String {
    let perms_summary = if preflight.all_granted() {
        tr(
            translator,
            loc,
            "doctor-perms-all-ok",
            None,
            "All 9 required permissions are active.",
        )
    } else {
        let missing = preflight.missing_names().join(", ");
        let mut args = FluentArgs::new();
        args.set("count", preflight.missing_count());
        args.set("missing", missing.as_str());
        tr(
            translator,
            loc,
            "doctor-perms-missing",
            Some(&args),
            &format!("Missing permissions: {missing}"),
        )
    };
    format!(
        "**{}**\n{perms_summary}\n{}",
        tr(
            translator,
            loc,
            "doctor-field-permissions",
            None,
            "Bot Permission Preflight",
        ),
        preflight.format_diagnostic_lines()
    )
}

const fn count_module_warnings(config: &GuildConfig) -> usize {
    let mut warnings = 0usize;
    if config.moderator_role_id.is_none() {
        warnings += 1;
    }
    if config.audit_log_channel_id.is_none() {
        warnings += 1;
    }
    warnings
}
