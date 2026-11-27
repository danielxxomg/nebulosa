//! `/setup` Components V2 Control Center backed by `GuildConfigService` -> Turso + Outbox.

use std::fmt::Write as _;

use nebulosa_app::{FluentArgs, Translator};
use nebulosa_domain::{ChannelId, GuildConfig, GuildId, Locale, RoleId, SetupPolicy};
use twilight_cache_inmemory::DefaultInMemoryCache;
use twilight_interactions::command::{
    CommandInputData, CommandModel, CommandOption, CreateCommand, CreateOption, DescLocalizations,
};
use twilight_model::application::interaction::Interaction;
use twilight_model::application::interaction::application_command::CommandData;
use twilight_model::application::interaction::message_component::MessageComponentInteractionData;
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::{
    ButtonStyle, SelectMenuType, SeparatorSpacingSize,
};
use twilight_model::guild::Permissions;
use twilight_model::http::interaction::InteractionResponse;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, RoleMarker};
use twilight_util::builder::message::{
    ActionRowBuilder, ButtonBuilder, ContainerBuilder, SectionBuilder, SelectMenuBuilder,
    SelectMenuOptionBuilder, SeparatorBuilder, TextDisplayBuilder,
};

use crate::commands::{
    CID_SETUP_DOCTOR, CID_SETUP_HELP, CID_SETUP_LOCALE, CID_SETUP_POLICY_TOGGLE, CID_SETUP_REFRESH,
};
use crate::components::{
    NEBULOSA_ACCENT_COLOR, truncate_chars, v2_channel_response, v2_update_response,
    validate_v2_components,
};
use crate::rbac::{
    BotPermissionReport, evaluate_bot_permissions, extract_actor_authority, resolve_bot_permissions,
};
use crate::{BotDependencies, DiscordError};

const fn setup_default_permissions() -> Permissions {
    Permissions::MANAGE_GUILD
}

fn setup_desc_localizations() -> DescLocalizations {
    DescLocalizations::new(
        "Configure Nebulosa language, access policy, roles, and core modules",
        [
            (
                "es-ES",
                "Configura el idioma, política de acceso, roles y módulos de Nebulosa",
            ),
            (
                "es-419",
                "Configura el idioma, política de acceso, roles y módulos de Nebulosa",
            ),
            (
                "ja",
                "Nebulosaの言語、権限ポリシー、ロール、各モジュールを設定します",
            ),
            ("zh-CN", "配置 Nebulosa 的语言、权限策略、角色与核心模块"),
        ],
    )
}

/// Supported product locale choices for `/setup`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, CommandOption, CreateOption)]
pub enum LocaleChoice {
    /// Spanish (`es`).
    #[option(name = "Español (es)", value = "es")]
    Es,
    /// English (`en`).
    #[option(name = "English (en)", value = "en")]
    En,
    /// Japanese (`ja`).
    #[option(name = "日本語 (ja)", value = "ja")]
    Ja,
    /// Simplified Chinese (`zh-CN`).
    #[option(name = "简体中文 (zh-CN)", value = "zh-CN")]
    ZhCn,
}

impl From<LocaleChoice> for Locale {
    fn from(choice: LocaleChoice) -> Self {
        match choice {
            LocaleChoice::Es => Self::Es,
            LocaleChoice::En => Self::En,
            LocaleChoice::Ja => Self::Ja,
            LocaleChoice::ZhCn => Self::ZhCn,
        }
    }
}

/// Access policy choices controlling who may run `/setup` and `/doctor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, CommandOption, CreateOption)]
pub enum SetupPolicyChoice {
    /// Guild owner, `ADMINISTRATOR`, or `MANAGE_GUILD` (default).
    #[option(name = "Admin or Manage Server", value = "admin_or_manage")]
    AdminOrManageServer,
    /// Strictly guild owner or `ADMINISTRATOR`.
    #[option(name = "Strict Admin Only", value = "strict_admin")]
    StrictAdminOnly,
}

impl From<SetupPolicyChoice> for SetupPolicy {
    fn from(choice: SetupPolicyChoice) -> Self {
        match choice {
            SetupPolicyChoice::AdminOrManageServer => Self::AdminOrManageServer,
            SetupPolicyChoice::StrictAdminOnly => Self::StrictAdminOnly,
        }
    }
}

/// `/setup` slash command model.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "setup",
    desc_localizations = "setup_desc_localizations",
    default_permissions = "setup_default_permissions",
    contexts = "guild"
)]
pub struct SetupCommand {
    /// Default server language (es, en, ja, zh-CN)
    pub locale: Option<LocaleChoice>,
    /// Who may run /setup and /doctor
    pub setup_policy: Option<SetupPolicyChoice>,
    /// Fallback moderator role for moderation commands
    pub moderator_role: Option<Id<RoleMarker>>,
    /// Channel for structured guild audit logs
    #[command(channel_types = "guild_text guild_announcement")]
    pub audit_channel: Option<Id<ChannelMarker>>,
    /// Enable or disable member welcome greetings
    pub welcome: Option<bool>,
    /// Enable or disable member goodbye notices
    pub goodbye: Option<bool>,
    /// Enable or disable message XP and level rewards
    pub xp: Option<bool>,
    /// Ticket transcript retention window in days (1-3650)
    #[command(min_value = 1, max_value = 3650)]
    pub tickets: Option<i64>,
    /// Base coin reward for /economy daily (1-100000)
    #[command(min_value = 1, max_value = 100_000)]
    pub daily: Option<i64>,
}

impl SetupCommand {
    const fn has_mutations(&self) -> bool {
        self.locale.is_some()
            || self.setup_policy.is_some()
            || self.moderator_role.is_some()
            || self.audit_channel.is_some()
            || self.welcome.is_some()
            || self.goodbye.is_some()
            || self.xp.is_some()
            || self.tickets.is_some()
            || self.daily.is_some()
    }

    fn apply_to(&self, cfg: &mut GuildConfig) -> Result<(), nebulosa_domain::DomainError> {
        if let Some(locale) = self.locale {
            cfg.locale = locale.into();
        }
        if let Some(policy) = self.setup_policy {
            cfg.setup_policy = policy.into();
        }
        if let Some(role) = self.moderator_role {
            cfg.moderator_role_id = Some(RoleId::new(role.get())?);
        }
        if let Some(channel) = self.audit_channel {
            cfg.audit_log_channel_id = Some(ChannelId::new(channel.get())?);
        }
        if let Some(welcome) = self.welcome {
            cfg.welcome.enabled = welcome;
        }
        if let Some(goodbye) = self.goodbye {
            cfg.goodbye.enabled = goodbye;
        }
        if let Some(xp) = self.xp {
            cfg.xp.enabled = xp;
        }
        if let Some(retention_days) = self.tickets {
            cfg.tickets.retention_days = u32::try_from(retention_days).map_err(|_| {
                nebulosa_domain::DomainError::Validation(
                    "tickets retention days out of range".to_owned(),
                )
            })?;
        }
        if let Some(daily_coins) = self.daily {
            cfg.daily_base_coins = u64::try_from(daily_coins).map_err(|_| {
                nebulosa_domain::DomainError::Validation("daily coins must be positive".to_owned())
            })?;
        }
        Ok(())
    }
}

/// Executes `/setup` slash command and returns an ephemeral Components V2 Control Center.
///
/// # Errors
///
/// Returns [`DiscordError`] on permission denial, invalid inputs, or storage errors.
pub async fn handle_command(
    interaction: &Interaction,
    data: &CommandData,
    cache: &DefaultInMemoryCache,
    deps: &BotDependencies,
) -> Result<InteractionResponse, DiscordError> {
    let tw_guild_id = interaction.guild_id.ok_or(DiscordError::GuildOnly)?;
    let guild_id = GuildId::new(tw_guild_id.get())?;
    let actor = extract_actor_authority(interaction, cache)?;

    let parsed = SetupCommand::from_interaction(CommandInputData::from(data.clone()))
        .map_err(|err| DiscordError::ParseCommand(err.to_string()))?;

    let mutated = parsed.has_mutations();
    let config = if mutated {
        deps.guild_configs
            .update_authorized(&actor, guild_id, |cfg| parsed.apply_to(cfg))
            .await?
    } else {
        deps.guild_configs.authorize_view(&actor, guild_id).await?
    };

    let guild_name = resolve_guild_name(cache, tw_guild_id);
    let notice = render_setup_notice(mutated, config.locale, &guild_name, &deps.translator);
    let preflight = evaluate_bot_permissions(resolve_bot_permissions(
        Some(interaction),
        cache,
        tw_guild_id,
        interaction_channel_id(interaction),
    ));

    let components = build_setup_dashboard_components(
        &config,
        &guild_name,
        Some(&notice),
        &preflight,
        &deps.translator,
    )?;
    v2_channel_response(components, true)
}

/// Handles interactive Components V2 controls inside `/setup` (`locale` select,
/// policy toggle, and refresh), re-enforcing RBAC on every interaction.
///
/// # Errors
///
/// Returns [`DiscordError`] if unauthorized or persistence fails.
pub async fn handle_component(
    interaction: &Interaction,
    component: &MessageComponentInteractionData,
    cache: &DefaultInMemoryCache,
    deps: &BotDependencies,
) -> Result<InteractionResponse, DiscordError> {
    let tw_guild_id = interaction.guild_id.ok_or(DiscordError::GuildOnly)?;
    let guild_id = GuildId::new(tw_guild_id.get())?;
    let actor = extract_actor_authority(interaction, cache)?;
    let guild_name = resolve_guild_name(cache, tw_guild_id);

    let (config, notice) = match component.custom_id.as_str() {
        CID_SETUP_LOCALE => {
            let tag = component.values.first().ok_or_else(|| {
                DiscordError::Validation("missing selected locale value".to_owned())
            })?;
            let next_locale = Locale::from_discord_tag(tag)?;
            let updated = deps
                .guild_configs
                .update_authorized(&actor, guild_id, |cfg| {
                    cfg.locale = next_locale;
                    Ok(())
                })
                .await?;
            let mut args = FluentArgs::new();
            args.set("locale", updated.locale.as_tag());
            let note = deps
                .translator
                .translate(updated.locale, "setup-locale-updated", Some(&args))
                .unwrap_or_else(|_| format!("Locale updated to {}", updated.locale));
            (updated, note)
        }
        CID_SETUP_POLICY_TOGGLE => {
            let updated = deps
                .guild_configs
                .update_authorized(&actor, guild_id, |cfg| {
                    cfg.setup_policy = match cfg.setup_policy {
                        SetupPolicy::AdminOrManageServer => SetupPolicy::StrictAdminOnly,
                        SetupPolicy::StrictAdminOnly => SetupPolicy::AdminOrManageServer,
                    };
                    Ok(())
                })
                .await?;
            let policy_label =
                translate_policy(updated.setup_policy, updated.locale, &deps.translator);
            let mut args = FluentArgs::new();
            args.set("policy", policy_label.as_str());
            let note = deps
                .translator
                .translate(updated.locale, "setup-policy-updated", Some(&args))
                .unwrap_or_else(|_| format!("Policy updated: {policy_label}"));
            (updated, note)
        }
        CID_SETUP_REFRESH => {
            let current = deps.guild_configs.authorize_view(&actor, guild_id).await?;
            let note = render_setup_notice(false, current.locale, &guild_name, &deps.translator);
            (current, note)
        }
        _ => {
            return Err(DiscordError::Validation(
                "unknown setup component action".to_owned(),
            ));
        }
    };

    let preflight = evaluate_bot_permissions(resolve_bot_permissions(
        Some(interaction),
        cache,
        tw_guild_id,
        interaction_channel_id(interaction),
    ));

    let components = build_setup_dashboard_components(
        &config,
        &guild_name,
        Some(&notice),
        &preflight,
        &deps.translator,
    )?;
    v2_update_response(components)
}

/// Builds and validates the Components V2 `/setup` Control Center container.
///
/// # Errors
///
/// Returns [`DiscordError::Validation`] if built components fail V2 checks.
pub fn build_setup_dashboard_components(
    config: &GuildConfig,
    guild_name: &str,
    notice: Option<&str>,
    preflight: &BotPermissionReport,
    translator: &Translator,
) -> Result<Vec<Component>, DiscordError> {
    let loc = config.locale;
    let safe_guild = truncate_chars(guild_name, 100);
    let title = tr(
        translator,
        loc,
        "setup-title",
        None,
        "Nebulosa Control Center",
    );
    let mut sub_args = FluentArgs::new();
    sub_args.set("guild", safe_guild.as_str());
    let subtitle = tr(
        translator,
        loc,
        "setup-subtitle",
        Some(&sub_args),
        &safe_guild,
    );

    let header = SectionBuilder::new(
        ButtonBuilder::new(ButtonStyle::Secondary)
            .custom_id(CID_SETUP_REFRESH)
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

    let core_block = format_core_settings(config, notice, translator);
    let modules_block = format_modules_and_preflight(config, preflight, translator);
    let locale_row = build_locale_select_row(loc, translator);
    let action_buttons = build_setup_action_row(loc, translator);

    let container = ContainerBuilder::new()
        .accent_color(Some(NEBULOSA_ACCENT_COLOR))
        .component(header)
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        )
        .component(TextDisplayBuilder::new(truncate_chars(&core_block, 2_000)).build())
        .component(TextDisplayBuilder::new(truncate_chars(&modules_block, 2_000)).build())
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        )
        .component(locale_row)
        .component(action_buttons)
        .build();

    let components = vec![Component::Container(container)];
    validate_v2_components(&components)?;
    Ok(components)
}

fn build_locale_select_row(active_locale: Locale, translator: &Translator) -> Component {
    let mut locale_select = SelectMenuBuilder::new(CID_SETUP_LOCALE, SelectMenuType::Text)
        .placeholder(truncate_chars(
            &tr(
                translator,
                active_locale,
                "setup-select-locale-placeholder",
                None,
                "Select server language...",
            ),
            150,
        ))
        .min_values(1)
        .max_values(1);

    for (item_locale, label, desc) in [
        (Locale::Es, "Español (es)", "Idioma español"),
        (Locale::En, "English (en)", "English language"),
        (Locale::Ja, "日本語 (ja)", "日本語表示"),
        (Locale::ZhCn, "简体中文 (zh-CN)", "简体中文显示"),
    ] {
        locale_select = locale_select.option(
            SelectMenuOptionBuilder::new(label, item_locale.as_tag())
                .description(desc)
                .default(active_locale == item_locale),
        );
    }

    Component::ActionRow(
        ActionRowBuilder::new()
            .component(locale_select.build())
            .build(),
    )
}

fn build_setup_action_row(loc: Locale, translator: &Translator) -> Component {
    Component::ActionRow(
        ActionRowBuilder::new()
            .component(
                ButtonBuilder::new(ButtonStyle::Primary)
                    .custom_id(CID_SETUP_POLICY_TOGGLE)
                    .label(truncate_chars(
                        &tr(
                            translator,
                            loc,
                            "setup-btn-toggle-policy",
                            None,
                            "Toggle Policy",
                        ),
                        80,
                    ))
                    .build(),
            )
            .component(
                ButtonBuilder::new(ButtonStyle::Secondary)
                    .custom_id(CID_SETUP_DOCTOR)
                    .label(truncate_chars(
                        &tr(translator, loc, "setup-btn-doctor", None, "Run Doctor"),
                        80,
                    ))
                    .build(),
            )
            .component(
                ButtonBuilder::new(ButtonStyle::Secondary)
                    .custom_id(CID_SETUP_HELP)
                    .label(truncate_chars(
                        &tr(translator, loc, "setup-btn-help", None, "Help Guide"),
                        80,
                    ))
                    .build(),
            )
            .build(),
    )
}

fn format_core_settings(
    config: &GuildConfig,
    notice: Option<&str>,
    translator: &Translator,
) -> String {
    let loc = config.locale;
    let unset = tr(translator, loc, "setup-status-unset", None, "Not set");
    let mod_role = config
        .moderator_role_id
        .map_or_else(|| unset.clone(), |r| format!("<@&{}>", r.get()));
    let audit_chan = config
        .audit_log_channel_id
        .map_or(unset, |c| format!("<#{}>", c.get()));
    let policy_label = translate_policy(config.setup_policy, loc, translator);

    let mut out = String::new();
    if let Some(msg) = notice
        && !msg.trim().is_empty()
    {
        let _ = writeln!(out, "{msg}\n");
    }
    let _ = writeln!(
        out,
        "• **{}:** `{}`",
        tr(translator, loc, "setup-field-locale", None, "Language"),
        config.locale.as_tag()
    );
    let _ = writeln!(
        out,
        "• **{}:** {policy_label}",
        tr(translator, loc, "setup-field-policy", None, "Setup Policy"),
    );
    let _ = writeln!(
        out,
        "• **{}:** {mod_role}",
        tr(
            translator,
            loc,
            "setup-field-mod-role",
            None,
            "Moderator Role"
        ),
    );
    let _ = write!(
        out,
        "• **{}:** {audit_chan}",
        tr(
            translator,
            loc,
            "setup-field-audit-channel",
            None,
            "Audit Channel",
        ),
    );
    out
}

fn format_modules_and_preflight(
    config: &GuildConfig,
    preflight: &BotPermissionReport,
    translator: &Translator,
) -> String {
    let loc = config.locale;
    let enabled = tr(translator, loc, "setup-status-enabled", None, "Enabled");
    let disabled = tr(translator, loc, "setup-status-disabled", None, "Disabled");

    let flag_label = |on: bool| {
        if on {
            enabled.as_str()
        } else {
            disabled.as_str()
        }
    };

    let preflight_line = if preflight.all_granted() {
        tr(
            translator,
            loc,
            "setup-preflight-ok",
            None,
            "Bot permissions OK.",
        )
    } else {
        let missing = preflight.missing_names().join(", ");
        let mut args = FluentArgs::new();
        args.set("count", preflight.missing_count());
        args.set("missing", missing.as_str());
        tr(
            translator,
            loc,
            "setup-preflight-warn",
            Some(&args),
            &format!("Missing bot permissions: {missing}"),
        )
    };

    let mut out = String::new();
    let _ = writeln!(
        out,
        "• **{}:** {} | **{}:** {} | **{}:** {}",
        tr(translator, loc, "setup-field-welcome", None, "Welcome"),
        flag_label(config.welcome.enabled),
        tr(translator, loc, "setup-field-goodbye", None, "Goodbye"),
        flag_label(config.goodbye.enabled),
        tr(translator, loc, "setup-field-xp", None, "XP & Levels"),
        flag_label(config.xp.enabled),
    );
    let _ = writeln!(
        out,
        "• **{}:** {}d | **{}:** {} coins",
        tr(
            translator,
            loc,
            "setup-field-tickets",
            None,
            "Ticket Retention"
        ),
        config.tickets.retention_days,
        tr(
            translator,
            loc,
            "setup-field-daily",
            None,
            "Daily Base Reward"
        ),
        config.daily_base_coins,
    );
    let _ = write!(out, "{preflight_line}");
    out
}

fn translate_policy(policy: SetupPolicy, locale: Locale, translator: &Translator) -> String {
    match policy {
        SetupPolicy::AdminOrManageServer => tr(
            translator,
            locale,
            "setup-policy-admin-manage",
            None,
            "Admin or Manage Server",
        ),
        SetupPolicy::StrictAdminOnly => tr(
            translator,
            locale,
            "setup-policy-strict-admin",
            None,
            "Strict Admin Only",
        ),
    }
}

fn render_setup_notice(
    mutated: bool,
    locale: Locale,
    guild_name: &str,
    translator: &Translator,
) -> String {
    if mutated {
        let mut args = FluentArgs::new();
        args.set("guild", guild_name);
        tr(
            translator,
            locale,
            "setup-saved",
            Some(&args),
            "Configuration saved.",
        )
    } else {
        tr(
            translator,
            locale,
            "setup-no-changes",
            None,
            "Showing live configuration.",
        )
    }
}

pub(crate) fn resolve_guild_name(
    cache: &DefaultInMemoryCache,
    guild_id: Id<twilight_model::id::marker::GuildMarker>,
) -> String {
    cache.guild(guild_id).map_or_else(
        || format!("Guild {}", guild_id.get()),
        |g| truncate_chars(g.name(), 100),
    )
}

#[allow(deprecated)]
pub(crate) fn interaction_channel_id(interaction: &Interaction) -> Option<Id<ChannelMarker>> {
    interaction
        .channel
        .as_ref()
        .map(|c| c.id)
        .or(interaction.channel_id)
}

pub(crate) fn tr(
    translator: &Translator,
    locale: Locale,
    key: &str,
    args: Option<&FluentArgs<'_>>,
    fallback: &str,
) -> String {
    translator
        .translate(locale, key, args)
        .unwrap_or_else(|_| fallback.to_owned())
}
