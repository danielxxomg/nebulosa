//! Greeting slash configuration & preview command (Phase 4).

use std::fmt::Write as _;
use std::sync::Arc;

use nebulosa_app::greetings::{
    ConfigureGreetingInput, GreetingDispatchStatus, GreetingExecution, GreetingKind,
    GreetingOutcome, GreetingQueue, GreetingRequest, GreetingService,
};
use nebulosa_app::{CardFormat, FluentArgs, Translator};
use nebulosa_domain::{ChannelId, GreetingMode, GuildConfig, GuildId, UserId};
use twilight_cache_inmemory::DefaultInMemoryCache;
use twilight_interactions::command::{
    CommandInputData, CommandModel, CommandOption, CreateCommand, CreateOption, DescLocalizations,
    ResolvedUser,
};
use twilight_model::application::command::Command;
use twilight_model::application::interaction::Interaction;
use twilight_model::application::interaction::application_command::CommandData;
use twilight_model::channel::message::component::SeparatorSpacingSize;
use twilight_model::channel::message::{Component, MessageFlags};
use twilight_model::gateway::payload::incoming::{MemberAdd, MemberRemove};
use twilight_model::guild::Permissions;
use twilight_model::http::attachment::Attachment;
use twilight_model::http::interaction::InteractionResponse;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, GuildMarker};
use twilight_model::user::User;
use twilight_util::builder::interaction_response::ChannelMessageBuilder;
use twilight_util::builder::message::{ContainerBuilder, SeparatorBuilder, TextDisplayBuilder};

use crate::commands::setup::{resolve_guild_name, tr};
use crate::components::{
    NEBULOSA_ACCENT_COLOR, NEBULOSA_SUCCESS_ACCENT_COLOR, build_v2_card_attachment_components,
    no_allowed_mentions, truncate_chars, v2_channel_response, validate_v2_components,
};
use crate::rbac::extract_actor_authority;
use crate::{BotDependencies, DiscordError};

const fn greeting_default_permissions() -> Permissions {
    Permissions::MANAGE_GUILD
}

fn greeting_desc_localizations() -> DescLocalizations {
    DescLocalizations::new(
        "Configure and preview welcome and goodbye greetings",
        [
            (
                "es-ES",
                "Configura y previsualiza los mensajes de bienvenida y despedida",
            ),
            (
                "es-419",
                "Configura y previsualiza los mensajes de bienvenida y despedida",
            ),
            (
                "ja",
                "ウェルカム・お見送りメッセージの設定とプレビューを行います",
            ),
            ("zh-CN", "配置并预览成员欢迎与告别消息"),
        ],
    )
}

/// Greeting flow choice (`welcome` or `goodbye`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, CommandOption, CreateOption)]
pub enum GreetingKindChoice {
    /// Member join welcome greeting.
    #[option(name = "Welcome", value = "welcome")]
    Welcome,
    /// Member leave goodbye greeting.
    #[option(name = "Goodbye", value = "goodbye")]
    Goodbye,
}

impl From<GreetingKindChoice> for GreetingKind {
    fn from(choice: GreetingKindChoice) -> Self {
        match choice {
            GreetingKindChoice::Welcome => Self::Welcome,
            GreetingKindChoice::Goodbye => Self::Goodbye,
        }
    }
}

/// Delivery mode choice (`card` or `text`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, CommandOption, CreateOption)]
pub enum GreetingModeChoice {
    /// Visual card rendered via Takumi with Components V2 fallback.
    #[option(name = "Card", value = "card")]
    Card,
    /// Lightweight Components V2 text message.
    #[option(name = "Text", value = "text")]
    Text,
}

impl From<GreetingModeChoice> for GreetingMode {
    fn from(choice: GreetingModeChoice) -> Self {
        match choice {
            GreetingModeChoice::Card => Self::Card,
            GreetingModeChoice::Text => Self::Text,
        }
    }
}

/// `/greeting` slash command model.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "greeting",
    desc_localizations = "greeting_desc_localizations",
    default_permissions = "greeting_default_permissions",
    contexts = "guild"
)]
pub enum GreetingCommand {
    /// Configure welcome or goodbye delivery settings
    #[command(name = "config")]
    Config(GreetingConfigSubcommand),
    /// Preview a welcome or goodbye greeting through the live pipeline
    #[command(name = "preview")]
    Preview(Box<GreetingPreviewSubcommand>),
}

/// `/greeting config` subcommand options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "config", desc = "Configure welcome or goodbye settings")]
pub struct GreetingConfigSubcommand {
    /// Greeting flow to configure (welcome or goodbye)
    pub kind: GreetingKindChoice,
    /// Enable or disable this greeting flow
    pub enabled: Option<bool>,
    /// Target channel for welcome or goodbye messages
    #[command(channel_types = "guild_text guild_announcement")]
    pub channel: Option<Id<ChannelMarker>>,
    /// Visual card or Components V2 text delivery mode
    pub mode: Option<GreetingModeChoice>,
    /// Optional custom message template (pass empty string to clear)
    #[command(max_length = 1000)]
    pub custom_message: Option<String>,
}

/// `/greeting preview` subcommand options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "preview",
    desc = "Preview a welcome or goodbye greeting via the live pipeline"
)]
pub struct GreetingPreviewSubcommand {
    /// Greeting flow to preview (welcome or goodbye)
    pub kind: GreetingKindChoice,
    /// Member to preview (defaults to yourself)
    pub member: Option<ResolvedUser>,
}

/// Gateway member lifecycle event routed to [`dispatch_member_greeting`].
#[derive(Debug, Clone, Copy)]
pub enum MemberGreetingEvent<'a> {
    /// `GUILD_MEMBER_ADD` gateway payload.
    Add(&'a MemberAdd),
    /// `GUILD_MEMBER_REMOVE` gateway payload.
    Remove(&'a MemberRemove),
}

/// Builds the `/greeting` Twilight [`Command`] definition for startup registration.
#[must_use]
pub fn create_command() -> Command {
    GreetingCommand::create_command().into()
}

/// Constructs a [`GreetingService`] wired to [`BotDependencies`].
#[must_use]
pub fn build_greeting_service(deps: &BotDependencies) -> GreetingService {
    let mut service = GreetingService::new(
        Arc::clone(&deps.guild_configs),
        Arc::clone(&deps.translator),
        Arc::clone(&deps.renderer),
    );
    if let Some(gw) = &deps.gateway {
        service = service.with_gateway(Arc::clone(gw));
    }
    if let Some(cd) = &deps.card_delivery {
        service = service.with_card_delivery(Arc::clone(cd));
    }
    if let Some(audit) = &deps.audit_repo {
        service = service.with_audit_repo(Arc::clone(audit));
    }
    service
}

/// Executes `/greeting config|preview` and returns a validated Components V2 response.
///
/// # Errors
///
/// Returns [`DiscordError`] on permission denial, invalid inputs, or delivery errors.
pub async fn handle_interaction(
    interaction: &Interaction,
    data: &CommandData,
    cache: &DefaultInMemoryCache,
    deps: &BotDependencies,
) -> Result<InteractionResponse, DiscordError> {
    let tw_guild_id = interaction.guild_id.ok_or(DiscordError::GuildOnly)?;
    let guild_id = GuildId::new(tw_guild_id.get())?;
    let actor = extract_actor_authority(interaction, cache)?;

    let parsed = GreetingCommand::from_interaction(CommandInputData::from(data.clone()))
        .map_err(|err| DiscordError::ParseCommand(err.to_string()))?;

    let service = build_greeting_service(deps);
    let guild_name = resolve_guild_name(cache, tw_guild_id);

    match parsed {
        GreetingCommand::Config(sub) => {
            let kind: GreetingKind = sub.kind.into();
            let channel_id = sub.channel.map(|id| ChannelId::new(id.get())).transpose()?;
            let input = ConfigureGreetingInput {
                kind,
                enabled: sub.enabled,
                channel_id,
                mode: sub.mode.map(Into::into),
                custom_message: sub.custom_message,
            };
            let updated = service.configure_greeting(&actor, guild_id, input).await?;
            let components =
                build_config_saved_components(kind, &updated, &guild_name, &deps.translator)?;
            v2_channel_response(components, true)
        }
        GreetingCommand::Preview(sub) => {
            let _cfg = service.authorize_manage(&actor, guild_id).await?;
            let (user_id, username) =
                resolve_preview_target(interaction, &sub, cache, tw_guild_id)?;
            let member_count = resolve_member_count(cache, tw_guild_id);

            let outcome = service
                .execute_greeting(GreetingRequest {
                    guild_id,
                    user_id,
                    username,
                    guild_name,
                    kind: sub.kind.into(),
                    member_count,
                    dry_run: true,
                    override_channel_id: None,
                })
                .await?;

            match outcome {
                GreetingOutcome::Preview(exec) => build_preview_response(&exec, &deps.translator),
                GreetingOutcome::Delivered(_)
                | GreetingOutcome::SkippedDisabled { .. }
                | GreetingOutcome::SkippedNoChannel { .. } => Err(DiscordError::Validation(
                    "unexpected non-preview outcome from dry_run execution".to_owned(),
                )),
            }
        }
    }
}

/// Dispatches a live `MemberAdd` or `MemberRemove` gateway event through [`GreetingQueue`]
/// (when provided) or directly via [`GreetingService::execute_greeting`].
///
/// # Errors
///
/// Returns [`DiscordError`] if ID validation or fallback delivery fails.
pub async fn dispatch_member_greeting(
    event: MemberGreetingEvent<'_>,
    cache: &DefaultInMemoryCache,
    deps: &BotDependencies,
    queue: Option<&GreetingQueue>,
) -> Result<GreetingDispatchStatus, DiscordError> {
    let (tw_guild_id, user, nick, kind) = match event {
        MemberGreetingEvent::Add(ev) => (
            ev.guild_id,
            &ev.member.user,
            ev.member.nick.as_deref(),
            GreetingKind::Welcome,
        ),
        MemberGreetingEvent::Remove(ev) => (ev.guild_id, &ev.user, None, GreetingKind::Goodbye),
    };

    let guild_id = GuildId::new(tw_guild_id.get())?;
    let user_id = UserId::new(user.id.get())?;
    let username = resolve_member_display_name(user, nick);
    let guild_name = resolve_guild_name(cache, tw_guild_id);
    let member_count = resolve_member_count(cache, tw_guild_id);

    let request = GreetingRequest {
        guild_id,
        user_id,
        username,
        guild_name,
        kind,
        member_count,
        dry_run: false,
        override_channel_id: None,
    };

    if let Some(bounded_queue) = queue {
        Ok(bounded_queue.enqueue(request).await?)
    } else {
        let outcome = build_greeting_service(deps)
            .execute_greeting(request)
            .await?;
        Ok(match outcome {
            GreetingOutcome::SkippedDisabled { .. } => GreetingDispatchStatus::SkippedDisabled,
            GreetingOutcome::SkippedNoChannel { .. } => GreetingDispatchStatus::SkippedNoChannel,
            other => GreetingDispatchStatus::Completed(other),
        })
    }
}

fn build_config_saved_components(
    kind: GreetingKind,
    config: &GuildConfig,
    guild_name: &str,
    translator: &Translator,
) -> Result<Vec<Component>, DiscordError> {
    let loc = config.locale;
    let slice = kind.config_from(config);

    let mut args = FluentArgs::new();
    args.set("guild", guild_name);
    let heading = tr(
        translator,
        loc,
        "greeting-config-saved",
        Some(&args),
        "Greeting configuration updated.",
    );

    let kind_label = tr(translator, loc, kind.label_ftl_key(), None, kind.as_str());
    let status_label = if slice.enabled {
        tr(translator, loc, "setup-status-enabled", None, "Enabled")
    } else {
        tr(translator, loc, "setup-status-disabled", None, "Disabled")
    };
    let unset = tr(translator, loc, "setup-status-unset", None, "Not set");
    let channel_display = slice
        .channel_id
        .map_or_else(|| unset.clone(), |c| format!("<#{}>", c.get()));
    let mode_slug = match slice.mode {
        GreetingMode::Card => "card",
        GreetingMode::Text => "text",
    };

    let mut summary = String::new();
    let _ = writeln!(summary, "• **{kind_label}:** {status_label}");
    let _ = write!(summary, "• {channel_display} · `{mode_slug}`");
    if let Some(template) = slice.custom_message.as_deref() {
        let _ = write!(summary, "\n> {}", truncate_chars(template, 1_000));
    }

    let container = ContainerBuilder::new()
        .accent_color(Some(NEBULOSA_SUCCESS_ACCENT_COLOR))
        .component(TextDisplayBuilder::new(truncate_chars(&heading, 2_000)).build())
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        )
        .component(TextDisplayBuilder::new(truncate_chars(&summary, 2_000)).build())
        .build();

    let components = vec![Component::Container(container)];
    validate_v2_components(&components)?;
    Ok(components)
}

fn build_preview_response(
    exec: &GreetingExecution,
    translator: &Translator,
) -> Result<InteractionResponse, DiscordError> {
    let loc = exec.locale;
    let preview_note = tr(
        translator,
        loc,
        "greeting-preview-sent",
        None,
        "Preview rendered through the live greeting pipeline.",
    );

    let header_note = if exec.module_enabled {
        preview_note
    } else {
        let kind_label = tr(
            translator,
            loc,
            exec.kind.label_ftl_key(),
            None,
            exec.kind.as_str(),
        );
        let mut args = FluentArgs::new();
        args.set("kind", kind_label.as_str());
        let disabled_note = tr(
            translator,
            loc,
            "greeting-disabled",
            Some(&args),
            "Greeting messages are disabled in this server.",
        );
        format!("{preview_note}\n{disabled_note}")
    };

    if let Some(card) = exec.rendered_card.as_ref() {
        let filename = match card.format {
            CardFormat::AnimatedWebp => "card.webp",
            CardFormat::Png => "card.png",
        };
        let title_heading = format!("## {}", exec.title);
        let body_with_note = format!("{header_note}\n\n{}", exec.body);
        let components = build_v2_card_attachment_components(
            Some(&title_heading),
            &body_with_note,
            filename,
            Some(&exec.title),
            NEBULOSA_ACCENT_COLOR,
        )?;
        let attachment = Attachment::from_bytes(filename.to_owned(), card.bytes.clone(), 1);
        Ok(ChannelMessageBuilder::new()
            .flags(MessageFlags::EPHEMERAL | MessageFlags::IS_COMPONENTS_V2)
            .allowed_mentions(no_allowed_mentions())
            .components(components)
            .attachments([attachment])
            .build())
    } else {
        let container = ContainerBuilder::new()
            .accent_color(Some(NEBULOSA_ACCENT_COLOR))
            .component(TextDisplayBuilder::new(truncate_chars(&header_note, 2_000)).build())
            .component(
                SeparatorBuilder::new()
                    .spacing(SeparatorSpacingSize::Small)
                    .divider(true)
                    .build(),
            )
            .component(TextDisplayBuilder::new(truncate_chars(&exec.fallback_text, 2_000)).build())
            .build();
        v2_channel_response(vec![Component::Container(container)], true)
    }
}

fn resolve_preview_target(
    interaction: &Interaction,
    sub: &GreetingPreviewSubcommand,
    cache: &DefaultInMemoryCache,
    guild_id: Id<GuildMarker>,
) -> Result<(UserId, String), DiscordError> {
    if let Some(resolved) = sub.member.as_ref() {
        let user_id = UserId::new(resolved.resolved.id.get())?;
        let cached_nick = cache
            .member(guild_id, resolved.resolved.id)
            .and_then(|m| m.nick().map(str::to_owned));
        let nick = resolved
            .member
            .as_ref()
            .and_then(|m| m.nick.as_deref())
            .or(cached_nick.as_deref());
        let name = resolve_member_display_name(&resolved.resolved, nick);
        return Ok((user_id, name));
    }

    let user = interaction.author().ok_or(DiscordError::MissingMember)?;
    let user_id = UserId::new(user.id.get())?;
    let nick = interaction.member.as_ref().and_then(|m| m.nick.as_deref());
    let name = resolve_member_display_name(user, nick);
    Ok((user_id, name))
}

fn resolve_member_display_name(user: &User, nick: Option<&str>) -> String {
    let raw = nick
        .filter(|n| !n.trim().is_empty())
        .or_else(|| user.global_name.as_deref().filter(|g| !g.trim().is_empty()))
        .unwrap_or(&user.name);
    truncate_chars(raw.trim(), 64)
}

fn resolve_member_count(cache: &DefaultInMemoryCache, guild_id: Id<GuildMarker>) -> Option<u64> {
    cache
        .guild(guild_id)
        .and_then(|g| g.member_count())
        .or_else(|| {
            cache
                .guild_members(guild_id)
                .and_then(|m| u64::try_from(m.len()).ok())
        })
}
