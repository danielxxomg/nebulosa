//! Support tickets `/ticket` slash commands, Components V2 staff bar, modal intake, and sweeps (Phase 6).

use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use nebulosa_app::tickets::{
    OpenRootTicketParams, OpenSubticketParams, OpenTicketOutcome, TicketService,
    UpsertCategoryInput, parse_duplicate_active_message,
};
use nebulosa_app::{AppError, ClockPort, FluentArgs, SystemClock, Translator};
use nebulosa_domain::{
    ActorAuthority, CategoryId, ChannelId, CustomFieldDef, CustomFieldStyle, DomainError, GuildId,
    Locale, MAX_CUSTOM_FIELDS, PermissionKey, Ticket, TicketCategory, TicketId, TicketStatus,
    UserId, authorize_permission,
};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use twilight_cache_inmemory::DefaultInMemoryCache;
use twilight_interactions::command::{
    CommandInputData, CommandModel, CreateCommand, DescLocalizations,
};
use twilight_model::application::command::Command;
use twilight_model::application::interaction::Interaction;
use twilight_model::application::interaction::application_command::CommandData;
use twilight_model::application::interaction::message_component::MessageComponentInteractionData;
use twilight_model::application::interaction::modal::{
    ModalInteractionComponent, ModalInteractionData,
};
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::{
    ButtonStyle, SelectMenuType, SeparatorSpacingSize, TextInput, TextInputStyle,
};
use twilight_model::http::interaction::InteractionResponse;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, UserMarker};
use twilight_util::builder::interaction_response::ModalBuilder;
use twilight_util::builder::message::{
    ActionRowBuilder, ButtonBuilder, ContainerBuilder, LabelBuilder, SelectMenuBuilder,
    SelectMenuOptionBuilder, SeparatorBuilder, TextDisplayBuilder,
};

use crate::commands::moderation::{format_duration_human, parse_duration_secs};
use crate::commands::resolve_interaction_locale;
use crate::commands::setup::{interaction_channel_id, resolve_guild_name, tr};
use crate::components::{
    NEBULOSA_ACCENT_COLOR, NEBULOSA_SUCCESS_ACCENT_COLOR, NEBULOSA_WARN_ACCENT_COLOR,
    build_stale_component_response, build_v2_status_components, truncate_chars,
    v2_channel_response, v2_update_response, validate_v2_components,
};
use crate::rbac::extract_actor_authority;
use crate::{BotDependencies, DiscordError};

/// Prefix shared by all Components V2 ticket custom IDs.
pub const CID_TICKET_PREFIX: &str = "v2:ticket:";
/// Select menu custom ID on the public ticket panel.
pub const CID_TICKET_PANEL_SELECT: &str = "v2:ticket:panel:select";
/// Modal custom ID prefix (`v2:ticket:modal:open:<category_id>`).
pub const CID_TICKET_MODAL_OPEN_PREFIX: &str = "v2:ticket:modal:open:";
/// Staff action bar button custom ID prefix (`v2:ticket:bar:<action>:<ticket_id>`).
pub const CID_TICKET_BAR_PREFIX: &str = "v2:ticket:bar:";

const MODAL_FIELD_SUBJECT: &str = "subject";
const MODAL_FIELD_DESCRIPTION: &str = "description";
const MODAL_FIELD_CUSTOM_PREFIX: &str = "cf:";
const DEFAULT_MAINTENANCE_INTERVAL_SECS: u64 = 60;
const DEFAULT_PURGE_BATCH_LIMIT: u32 = 100;

fn ticket_desc_localizations() -> DescLocalizations {
    DescLocalizations::new(
        "Manage support tickets, categories, staff claims, timers, notes, and transcripts",
        [
            (
                "es-ES",
                "Gestiona tickets de soporte, categorías, reclamos, temporizadores, notas y transcripciones",
            ),
            (
                "es-419",
                "Gestiona tickets de soporte, categorías, reclamos, temporizadores, notas y transcripciones",
            ),
            (
                "ja",
                "サポートチケット、カテゴリ、担当、タイマー、メモ、ログを管理します",
            ),
            (
                "zh-CN",
                "管理客服工单、分类、认领、定时关闭、内部备注与聊天记录",
            ),
        ],
    )
}

/// `/ticket` slash command tree covering all ticket lifecycle operations.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "ticket",
    desc_localizations = "ticket_desc_localizations",
    contexts = "guild"
)]
pub enum TicketCommand {
    /// Post the Components V2 ticket panel with category selector
    #[command(name = "panel")]
    Panel(TicketPanelCommand),
    /// Open a new support ticket (via modal intake or direct subject)
    #[command(name = "open")]
    Open(TicketOpenCommand),
    /// Open a nested subticket under an active parent ticket
    #[command(name = "subticket")]
    Subticket(TicketSubticketCommand),
    /// List active tickets in this server
    #[command(name = "list")]
    List(TicketListCommand),
    /// Claim an open ticket as staff
    #[command(name = "claim")]
    Claim(TicketClaimCommand),
    /// Release a claimed ticket back to the queue
    #[command(name = "unclaim")]
    Unclaim(TicketUnclaimCommand),
    /// Transfer an active ticket to another staff member
    #[command(name = "transfer")]
    Transfer(TicketTransferCommand),
    /// Close a ticket and archive its compressed HTML transcript
    #[command(name = "close")]
    Close(TicketCloseCommand),
    /// Reopen a closed ticket
    #[command(name = "reopen")]
    Reopen(TicketReopenCommand),
    /// Generate and deliver a compressed HTML transcript
    #[command(name = "transcript")]
    Transcript(TicketTranscriptCommand),
    /// Manage scheduled automatic ticket close timers
    #[command(name = "timer")]
    Timer(TicketTimerGroup),
    /// Manage internal staff notes attached to a ticket
    #[command(name = "note")]
    Note(TicketNoteGroup),
    /// Configure ticket categories and up to 3 custom intake fields
    #[command(name = "category")]
    Category(TicketCategoryGroup),
    /// Reassign an active ticket to a different category
    #[command(name = "category-edit")]
    CategoryEdit(TicketCategoryEditCommand),
}

/// `/ticket panel` options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "panel",
    desc = "Post the Components V2 ticket panel in a channel"
)]
pub struct TicketPanelCommand {
    /// Target channel (defaults to current channel)
    #[command(channel_types = "guild_text guild_announcement")]
    pub channel: Option<Id<ChannelMarker>>,
    /// Optional custom panel title
    #[command(max_length = 120)]
    pub title: Option<String>,
    /// Optional custom panel description
    #[command(max_length = 500)]
    pub description: Option<String>,
}

/// `/ticket open` options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "open", desc = "Open a new support ticket")]
pub struct TicketOpenCommand {
    /// Category ID or name
    #[command(min_length = 1, max_length = 100)]
    pub category: String,
    /// Ticket subject (omit to open the interactive intake modal)
    #[command(min_length = 1, max_length = 200)]
    pub subject: Option<String>,
    /// Optional issue description
    #[command(max_length = 2000)]
    pub description: Option<String>,
    /// Optional Discord category channel parent
    #[command(channel_types = "guild_category")]
    pub discord_category: Option<Id<ChannelMarker>>,
}

/// `/ticket subticket` options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "subticket",
    desc = "Open a subticket under an active parent ticket"
)]
pub struct TicketSubticketCommand {
    /// Subticket subject
    #[command(min_length = 1, max_length = 200)]
    pub subject: String,
    /// Optional subticket details
    #[command(max_length = 2000)]
    pub description: Option<String>,
    /// Parent ticket ID (defaults to current channel's ticket)
    pub parent_ticket_id: Option<String>,
    /// Optional Discord category channel parent
    #[command(channel_types = "guild_category")]
    pub discord_category: Option<Id<ChannelMarker>>,
}

/// `/ticket list` options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "list", desc = "List active support tickets")]
pub struct TicketListCommand {
    /// Show only tickets you opened
    pub mine_only: Option<bool>,
}

/// `/ticket claim` options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "claim", desc = "Claim an open ticket as staff")]
pub struct TicketClaimCommand {
    /// Ticket ID (defaults to current ticket channel)
    pub ticket_id: Option<String>,
}

/// `/ticket unclaim` options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "unclaim", desc = "Release a claimed ticket back to the queue")]
pub struct TicketUnclaimCommand {
    /// Ticket ID (defaults to current ticket channel)
    pub ticket_id: Option<String>,
}

/// `/ticket reopen` options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "reopen", desc = "Reopen a closed ticket")]
pub struct TicketReopenCommand {
    /// Ticket ID (defaults to current ticket channel)
    pub ticket_id: Option<String>,
}

/// `/ticket transcript` options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "transcript",
    desc = "Generate and deliver a compressed HTML transcript"
)]
pub struct TicketTranscriptCommand {
    /// Ticket ID (defaults to current ticket channel)
    pub ticket_id: Option<String>,
}

/// `/ticket timer cancel` options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "cancel", desc = "Cancel a pending automatic close timer")]
pub struct TicketTimerCancelCommand {
    /// Ticket ID (defaults to current ticket channel)
    pub ticket_id: Option<String>,
}

/// `/ticket note list` options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "list", desc = "List internal staff notes on a ticket")]
pub struct TicketNoteListCommand {
    /// Ticket ID (defaults to current ticket channel)
    pub ticket_id: Option<String>,
}

/// `/ticket transfer` options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "transfer",
    desc = "Transfer an active ticket to another staff member"
)]
pub struct TicketTransferCommand {
    /// Staff member receiving the ticket
    pub user: Id<UserMarker>,
    /// Ticket ID (defaults to current ticket channel)
    pub ticket_id: Option<String>,
}

/// `/ticket close` options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "close",
    desc = "Close a ticket and archive its HTML transcript"
)]
pub struct TicketCloseCommand {
    /// Optional close reason
    #[command(max_length = 300)]
    pub reason: Option<String>,
    /// Delete the Discord ticket channel instead of locking it
    pub delete_channel: Option<bool>,
    /// Ticket ID (defaults to current ticket channel)
    pub ticket_id: Option<String>,
}

/// `/ticket timer` subcommand group.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "timer", desc = "Schedule or cancel automatic ticket close")]
pub enum TicketTimerGroup {
    /// Schedule automatic ticket close after a duration (e.g. 30m, 2h, 1d)
    #[command(name = "set")]
    Set(TicketTimerSetCommand),
    /// Cancel a pending automatic close timer
    #[command(name = "cancel")]
    Cancel(TicketTimerCancelCommand),
}

/// `/ticket timer set` options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "set", desc = "Schedule automatic ticket close")]
pub struct TicketTimerSetCommand {
    /// Delay until close (e.g. 30m, 2h, 1d)
    pub duration: String,
    /// Optional close reason
    #[command(max_length = 300)]
    pub reason: Option<String>,
    /// Ticket ID (defaults to current ticket channel)
    pub ticket_id: Option<String>,
}

/// `/ticket note` subcommand group.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "note", desc = "Manage internal staff notes on a ticket")]
pub enum TicketNoteGroup {
    /// Add an internal staff note
    #[command(name = "add")]
    Add(TicketNoteAddCommand),
    /// List internal staff notes on a ticket
    #[command(name = "list")]
    List(TicketNoteListCommand),
    /// Delete an internal note you authored
    #[command(name = "delete")]
    Delete(TicketNoteDeleteCommand),
}

/// `/ticket note add` options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "add", desc = "Add an internal staff note")]
pub struct TicketNoteAddCommand {
    /// Note text (1..=2000 chars)
    #[command(min_length = 1, max_length = 2000)]
    pub content: String,
    /// Ticket ID (defaults to current ticket channel)
    pub ticket_id: Option<String>,
}

/// `/ticket note delete` options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "delete", desc = "Delete an internal staff note you authored")]
pub struct TicketNoteDeleteCommand {
    /// Note ID to delete
    pub note_id: String,
    /// Ticket ID (defaults to current ticket channel)
    pub ticket_id: Option<String>,
}

/// `/ticket category` subcommand group.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "category",
    desc = "Create, update, delete, or list ticket categories"
)]
pub enum TicketCategoryGroup {
    /// Create or update a ticket category (with up to 3 custom modal fields)
    #[command(name = "upsert")]
    Upsert(TicketCategoryUpsertCommand),
    /// Delete a ticket category
    #[command(name = "delete")]
    Delete(TicketCategoryDeleteCommand),
    /// List configured ticket categories
    #[command(name = "list")]
    List(TicketCategoryListCommand),
}

/// `/ticket category upsert` options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "upsert", desc = "Create or update a ticket category")]
pub struct TicketCategoryUpsertCommand {
    /// Category name (1..=100 chars)
    #[command(min_length = 1, max_length = 100)]
    pub name: String,
    /// Existing category ID to update (leave empty to create new)
    pub category_id: Option<String>,
    /// Optional emoji badge
    #[command(max_length = 32)]
    pub emoji: Option<String>,
    /// Optional category description
    #[command(max_length = 100)]
    pub description: Option<String>,
    /// Display order position
    pub position: Option<i64>,
    /// Optional custom intake field #1 (`Label` or `key:Label`)
    #[command(max_length = 80)]
    pub field_1: Option<String>,
    /// Optional custom intake field #2 (`Label` or `key:Label`)
    #[command(max_length = 80)]
    pub field_2: Option<String>,
    /// Optional custom intake field #3 (`Label` or `key:Label`)
    #[command(max_length = 80)]
    pub field_3: Option<String>,
}

/// `/ticket category delete` options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "delete", desc = "Delete a ticket category")]
pub struct TicketCategoryDeleteCommand {
    /// Category ID to delete
    pub category_id: String,
}

/// `/ticket category list` options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "list", desc = "List configured ticket categories")]
pub struct TicketCategoryListCommand {}

/// `/ticket category-edit` options.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "category-edit",
    desc = "Reassign an active ticket to another category"
)]
pub struct TicketCategoryEditCommand {
    /// Target category name or ID
    #[command(min_length = 1, max_length = 100)]
    pub category: String,
    /// Ticket ID (defaults to current ticket channel)
    pub ticket_id: Option<String>,
}

/// Builds the `/ticket` Twilight [`Command`] definition for startup command sync.
#[must_use]
pub fn create_command() -> Command {
    TicketCommand::create_command().into()
}

/// Constructs a [`TicketService`] wired to [`BotDependencies`].
///
/// # Errors
///
/// Returns [`DiscordError::InvalidConfig`] when `ticket_repo`, `transcripts`, or
/// `channel_admin` ports are absent.
pub fn build_ticket_service(deps: &BotDependencies) -> Result<TicketService, DiscordError> {
    let repo = deps.ticket_repo.clone().ok_or_else(|| {
        DiscordError::InvalidConfig("ticket_repo port is not configured".to_owned())
    })?;
    let transcripts = deps.transcripts.clone().ok_or_else(|| {
        DiscordError::InvalidConfig("transcripts port is not configured".to_owned())
    })?;
    let channel_port = deps.channel_admin.clone().ok_or_else(|| {
        DiscordError::InvalidConfig("channel_admin port is not configured".to_owned())
    })?;

    let mut service = TicketService::new(
        Arc::clone(&deps.guild_configs),
        repo,
        transcripts,
        channel_port,
        Arc::clone(&deps.translator),
        Arc::new(SystemClock),
    );
    if let Some(cd) = &deps.card_delivery {
        service = service.with_card_delivery(Arc::clone(cd));
    }
    if let Some(gw) = &deps.gateway {
        service = service.with_gateway(Arc::clone(gw));
    }
    if let Some(audit) = &deps.audit_repo {
        service = service.with_audit_repo(Arc::clone(audit));
    }
    Ok(service)
}

/// Executes `/ticket` slash commands and returns a validated Components V2 response or Modal.
///
/// # Errors
///
/// Returns [`DiscordError`] on guild-context absence, RBAC denial, validation errors,
/// or backend port failures.
pub async fn handle_interaction(
    interaction: &Interaction,
    data: &CommandData,
    cache: &DefaultInMemoryCache,
    deps: &BotDependencies,
) -> Result<InteractionResponse, DiscordError> {
    let tw_guild_id = interaction.guild_id.ok_or(DiscordError::GuildOnly)?;
    let guild_id = GuildId::new(tw_guild_id.get())?;
    let actor = extract_actor_authority(interaction, cache)?;
    let locale = resolve_interaction_locale(interaction, deps, Locale::Es).await;
    let service = build_ticket_service(deps)?;
    let guild_name = resolve_guild_name(cache, tw_guild_id);

    let parsed = TicketCommand::from_interaction(CommandInputData::from(data.clone()))
        .map_err(|err| DiscordError::ParseCommand(err.to_string()))?;

    match parsed {
        TicketCommand::Panel(cmd) => {
            handle_panel(interaction, &service, guild_id, &actor, locale, deps, &cmd).await
        }
        TicketCommand::Open(cmd) => {
            handle_open(&service, guild_id, &actor, locale, deps, &cmd).await
        }
        TicketCommand::Subticket(cmd) => {
            handle_subticket(interaction, &service, guild_id, &actor, locale, deps, &cmd).await
        }
        TicketCommand::List(cmd) => {
            handle_list(&service, guild_id, &actor, locale, deps, &cmd).await
        }
        TicketCommand::Claim(cmd) => {
            let tid =
                resolve_target_ticket_id(interaction, &service, guild_id, cmd.ticket_id.as_deref())
                    .await?;
            let ticket = service.claim(guild_id, tid, &actor).await?;
            render_ticket_claimed(&ticket, &actor, locale, &deps.translator, false)
        }
        TicketCommand::Unclaim(cmd) => {
            let tid =
                resolve_target_ticket_id(interaction, &service, guild_id, cmd.ticket_id.as_deref())
                    .await?;
            let ticket = service.unclaim(guild_id, tid, &actor).await?;
            render_ticket_unclaimed(&ticket, locale, &deps.translator, false)
        }
        TicketCommand::Transfer(cmd) => {
            handle_transfer(interaction, &service, guild_id, &actor, locale, deps, &cmd).await
        }
        TicketCommand::Close(cmd) => {
            let tid =
                resolve_target_ticket_id(interaction, &service, guild_id, cmd.ticket_id.as_deref())
                    .await?;
            let outcome = service
                .close(
                    guild_id,
                    tid,
                    &actor,
                    &guild_name,
                    cmd.reason.as_deref(),
                    cmd.delete_channel.unwrap_or(false),
                )
                .await?;
            render_ticket_closed(&outcome.ticket, locale, &deps.translator, false)
        }
        TicketCommand::Reopen(cmd) => {
            let tid =
                resolve_target_ticket_id(interaction, &service, guild_id, cmd.ticket_id.as_deref())
                    .await?;
            let ticket = service.reopen(guild_id, tid, &actor).await?;
            render_ticket_reopened(&ticket, &actor, locale, &deps.translator, false)
        }
        TicketCommand::Transcript(cmd) => {
            let tid =
                resolve_target_ticket_id(interaction, &service, guild_id, cmd.ticket_id.as_deref())
                    .await?;
            let current_cid = interaction_channel_id(interaction)
                .map(|c| ChannelId::new(c.get()))
                .transpose()?;
            let result = service
                .request_transcript(guild_id, tid, &actor, &guild_name, current_cid)
                .await?;
            render_transcript_confirmation(
                tid,
                &result.storage_key,
                result.dm_delivered,
                locale,
                &deps.translator,
            )
        }
        TicketCommand::Timer(group) => {
            handle_timer_group(interaction, &service, guild_id, &actor, locale, deps, group).await
        }
        TicketCommand::Note(group) => {
            handle_note_group(interaction, &service, guild_id, &actor, locale, deps, group).await
        }
        TicketCommand::Category(group) => {
            handle_category_group(&service, guild_id, &actor, locale, deps, group).await
        }
        TicketCommand::CategoryEdit(cmd) => {
            handle_category_edit(interaction, &service, guild_id, &actor, &cmd).await
        }
    }
}

/// Handles `v2:ticket:*` select menu and staff action bar button interactions.
///
/// # Errors
///
/// Returns [`DiscordError`] on guild-context absence, RBAC denial, validation errors,
/// or backend port failures.
pub async fn handle_component(
    interaction: &Interaction,
    comp: &MessageComponentInteractionData,
    cache: &DefaultInMemoryCache,
    deps: &BotDependencies,
) -> Result<InteractionResponse, DiscordError> {
    let tw_guild_id = interaction.guild_id.ok_or(DiscordError::GuildOnly)?;
    let guild_id = GuildId::new(tw_guild_id.get())?;
    let actor = extract_actor_authority(interaction, cache)?;
    let locale = resolve_interaction_locale(interaction, deps, Locale::Es).await;
    let service = build_ticket_service(deps)?;
    let guild_name = resolve_guild_name(cache, tw_guild_id);

    if comp.custom_id == CID_TICKET_PANEL_SELECT {
        let selected_raw = comp
            .values
            .first()
            .ok_or_else(|| DiscordError::Validation("select a ticket category first".to_owned()))?;
        let cat_id: CategoryId = selected_raw.parse()?;
        let categories = service.list_categories(guild_id).await?;
        let category = categories
            .into_iter()
            .find(|c| c.id == cat_id)
            .ok_or_else(|| {
                DiscordError::Validation("selected ticket category no longer exists".to_owned())
            })?;
        let parent_discord_category_id = interaction_channel_id(interaction)
            .and_then(|cid| cache.channel(cid))
            .and_then(|c| c.parent_id)
            .and_then(|pid| ChannelId::new(pid.get()).ok());
        return build_open_ticket_modal_with_parent(&category, parent_discord_category_id);
    }

    if let Some(rest) = comp.custom_id.strip_prefix(CID_TICKET_BAR_PREFIX) {
        let Some((action, tid_raw)) = rest.split_once(':') else {
            return build_stale_component_response(locale, &deps.translator);
        };
        let ticket_id: TicketId = tid_raw.parse()?;
        match action {
            "claim" => {
                let ticket = service.claim(guild_id, ticket_id, &actor).await?;
                let components =
                    build_ticket_staff_bar_components(&ticket, None, locale, &deps.translator)?;
                v2_update_response(components)
            }
            "unclaim" => {
                let ticket = service.unclaim(guild_id, ticket_id, &actor).await?;
                let components =
                    build_ticket_staff_bar_components(&ticket, None, locale, &deps.translator)?;
                v2_update_response(components)
            }
            "close" => {
                let outcome = service
                    .close(guild_id, ticket_id, &actor, &guild_name, None, false)
                    .await?;
                let components = build_ticket_staff_bar_components(
                    &outcome.ticket,
                    None,
                    locale,
                    &deps.translator,
                )?;
                v2_update_response(components)
            }
            "reopen" => {
                let ticket = service.reopen(guild_id, ticket_id, &actor).await?;
                let components =
                    build_ticket_staff_bar_components(&ticket, None, locale, &deps.translator)?;
                v2_update_response(components)
            }
            "transcript" => {
                let current_cid = interaction_channel_id(interaction)
                    .map(|c| ChannelId::new(c.get()))
                    .transpose()?;
                let res = service
                    .request_transcript(guild_id, ticket_id, &actor, &guild_name, current_cid)
                    .await?;
                render_transcript_confirmation(
                    ticket_id,
                    &res.storage_key,
                    res.dm_delivered,
                    locale,
                    &deps.translator,
                )
            }
            _ => build_stale_component_response(locale, &deps.translator),
        }
    } else {
        build_stale_component_response(locale, &deps.translator)
    }
}

/// Handles `v2:ticket:modal:open:<category_id>` modal submissions for ticket creation.
///
/// # Errors
///
/// Returns [`DiscordError`] on guild-context absence, validation errors, or backend failures.
pub async fn handle_modal_submit(
    interaction: &Interaction,
    modal: &ModalInteractionData,
    cache: &DefaultInMemoryCache,
    deps: &BotDependencies,
) -> Result<InteractionResponse, DiscordError> {
    let tw_guild_id = interaction.guild_id.ok_or(DiscordError::GuildOnly)?;
    let guild_id = GuildId::new(tw_guild_id.get())?;
    let actor = extract_actor_authority(interaction, cache)?;
    let locale = resolve_interaction_locale(interaction, deps, Locale::Es).await;
    let service = build_ticket_service(deps)?;

    let Some(cat_raw) = modal.custom_id.strip_prefix(CID_TICKET_MODAL_OPEN_PREFIX) else {
        return build_stale_component_response(locale, &deps.translator);
    };
    let (category_id, parent_discord_category_id) = match cat_raw.split_once(':') {
        Some((cat_part, parent_part)) => {
            let cid: CategoryId = cat_part.parse()?;
            let pid = if parent_part.trim().is_empty() {
                None
            } else {
                Some(parent_part.parse::<ChannelId>()?)
            };
            (cid, pid)
        }
        None => (cat_raw.parse::<CategoryId>()?, None),
    };

    let fields = extract_modal_text_inputs(modal);
    let subject = fields
        .iter()
        .find(|(cid, _)| cid == MODAL_FIELD_SUBJECT)
        .map(|(_, v)| v.trim().to_owned())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DiscordError::Validation("ticket subject is required".to_owned()))?;
    let description = fields
        .iter()
        .find(|(cid, _)| cid == MODAL_FIELD_DESCRIPTION)
        .map(|(_, v)| v.trim().to_owned())
        .filter(|s| !s.is_empty());

    let categories = service.list_categories(guild_id).await?;
    let category = categories.into_iter().find(|c| c.id == category_id);
    let mut custom_answers = Vec::new();
    for (cid, val) in &fields {
        if let Some(key) = cid.strip_prefix(MODAL_FIELD_CUSTOM_PREFIX)
            && !val.trim().is_empty()
        {
            let label = category
                .as_ref()
                .and_then(|cat| cat.custom_fields.iter().find(|f| f.key == key))
                .map_or_else(|| key.to_owned(), |f| f.label.clone());
            custom_answers.push((label, val.trim().to_owned()));
        }
    }

    open_root_and_respond(
        &service,
        deps,
        locale,
        OpenRootTicketParams {
            guild_id,
            author_id: actor.user_id,
            category_id,
            subject,
            description,
            custom_answers,
            parent_discord_category_id,
        },
    )
    .await
}

/// Builds the native Components V2 ticket panel (`Container` + `SelectMenu`) with
/// all configured categories.
///
/// # Errors
///
/// Returns [`DiscordError::Validation`] if categories are empty or V2 limits fail.
pub fn build_ticket_panel_components(
    categories: &[TicketCategory],
    title_override: Option<&str>,
    desc_override: Option<&str>,
    locale: Locale,
    translator: &Translator,
) -> Result<Vec<Component>, DiscordError> {
    if categories.is_empty() {
        return Err(DiscordError::Validation(
            "create at least one ticket category via `/ticket category upsert` before posting a panel"
                .to_owned(),
        ));
    }

    let title = title_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(
            || {
                tr(
                    translator,
                    locale,
                    "ticket-panel-title",
                    None,
                    "Stellar Help Desk",
                )
            },
            ToOwned::to_owned,
        );
    let desc = desc_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(
            || {
                tr(
                    translator,
                    locale,
                    "ticket-panel-desc",
                    None,
                    "Pick a category below to open a private channel with the staff team.",
                )
            },
            ToOwned::to_owned,
        );

    let mut select = SelectMenuBuilder::new(CID_TICKET_PANEL_SELECT, SelectMenuType::Text)
        .placeholder(truncate_chars(&desc, 150))
        .min_values(1)
        .max_values(1);

    for cat in categories.iter().take(25) {
        let mut opt =
            SelectMenuOptionBuilder::new(truncate_chars(&cat.name, 100), cat.id.get().to_string());
        if let Some(d) = &cat.description {
            opt = opt.description(truncate_chars(d, 100));
        }
        select = select.option(opt.build());
    }

    let container = ContainerBuilder::new()
        .accent_color(Some(NEBULOSA_ACCENT_COLOR))
        .component(TextDisplayBuilder::new(truncate_chars(&format!("## {title}"), 2_000)).build())
        .component(TextDisplayBuilder::new(truncate_chars(&desc, 2_000)).build())
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        )
        .component(ActionRowBuilder::new().component(select.build()).build())
        .build();

    let components = vec![Component::Container(container)];
    validate_v2_components(&components)?;
    Ok(components)
}

/// Builds the Components V2 ticket status container with the 5-button staff action bar
/// (`Claim`, `Unclaim`, `Close`, `Reopen`, `Transcript`).
///
/// # Errors
///
/// Returns [`DiscordError::Validation`] if V2 component limits fail.
pub fn build_ticket_staff_bar_components(
    ticket: &Ticket,
    category_name: Option<&str>,
    locale: Locale,
    translator: &Translator,
) -> Result<Vec<Component>, DiscordError> {
    let seq = format!("{:04}", ticket.sequence_number);
    let accent = match ticket.status {
        TicketStatus::Open => NEBULOSA_ACCENT_COLOR,
        TicketStatus::Claimed => NEBULOSA_SUCCESS_ACCENT_COLOR,
        TicketStatus::Closed => NEBULOSA_WARN_ACCENT_COLOR,
    };
    let body = format_staff_bar_body(ticket, category_name);
    let row = build_staff_bar_action_row(ticket, locale, translator);

    let container = ContainerBuilder::new()
        .accent_color(Some(accent))
        .component(
            TextDisplayBuilder::new(truncate_chars(&format!("## Ticket #{seq}"), 2_000)).build(),
        )
        .component(TextDisplayBuilder::new(truncate_chars(&body, 2_000)).build())
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        )
        .component(row)
        .build();

    let components = vec![Component::Container(container)];
    validate_v2_components(&components)?;
    Ok(components)
}

/// Builds the immutable V2 intake summary posted when a ticket opens (never overwritten by
/// staff-bar status updates, so descriptions and custom answers remain intact).
///
/// # Errors
///
/// Returns [`DiscordError::Validation`] if V2 component limits fail.
pub fn build_ticket_intake_components(
    outcome: &OpenTicketOutcome,
    locale: Locale,
    translator: &Translator,
) -> Result<Vec<Component>, DiscordError> {
    let seq = format!("{:04}", outcome.ticket.sequence_number);
    let mut args = FluentArgs::new();
    args.set("ticket", seq.as_str());
    args.set("category", outcome.category.name.as_str());
    let heading = tr(
        translator,
        locale,
        "ticket-opened",
        Some(&args),
        &format!(
            "Ticket **#{seq}** created under **{}**. Please describe your issue clearly.",
            outcome.category.name
        ),
    );
    let mut body = format_staff_bar_body(&outcome.ticket, Some(&outcome.category.name));
    for (label, val) in &outcome.custom_answers {
        let _ = write!(body, "\n• **{label}:** {}", truncate_chars(val, 400));
    }
    let container = ContainerBuilder::new()
        .accent_color(Some(NEBULOSA_ACCENT_COLOR))
        .component(
            TextDisplayBuilder::new(truncate_chars(
                &format!("## Ticket #{seq}\n{heading}"),
                2_000,
            ))
            .build(),
        )
        .component(TextDisplayBuilder::new(truncate_chars(&body, 2_000)).build())
        .build();

    let components = vec![Component::Container(container)];
    validate_v2_components(&components)?;
    Ok(components)
}

/// Builds the Components V2 message posted when a ticket or subticket channel is created,
/// combining the localized welcome header, custom intake answers, and the 5-button staff bar.
///
/// # Errors
///
/// Returns [`DiscordError::Validation`] if V2 component limits fail.
pub fn build_opened_ticket_components(
    outcome: &OpenTicketOutcome,
    locale: Locale,
    translator: &Translator,
) -> Result<Vec<Component>, DiscordError> {
    let seq = format!("{:04}", outcome.ticket.sequence_number);
    let mut args = FluentArgs::new();
    args.set("ticket", seq.as_str());
    args.set("category", outcome.category.name.as_str());
    let heading = tr(
        translator,
        locale,
        "ticket-opened",
        Some(&args),
        &format!(
            "Ticket **#{seq}** created under **{}**. Please describe your issue clearly.",
            outcome.category.name
        ),
    );
    let mut body = format_staff_bar_body(&outcome.ticket, Some(&outcome.category.name));
    for (label, val) in &outcome.custom_answers {
        let _ = write!(body, "\n• **{label}:** {}", truncate_chars(val, 400));
    }
    let row = build_staff_bar_action_row(&outcome.ticket, locale, translator);

    let container = ContainerBuilder::new()
        .accent_color(Some(NEBULOSA_ACCENT_COLOR))
        .component(
            TextDisplayBuilder::new(truncate_chars(
                &format!("## Ticket #{seq}\n{heading}"),
                2_000,
            ))
            .build(),
        )
        .component(TextDisplayBuilder::new(truncate_chars(&body, 2_000)).build())
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        )
        .component(row)
        .build();

    let components = vec![Component::Container(container)];
    validate_v2_components(&components)?;
    Ok(components)
}

fn format_staff_bar_body(ticket: &Ticket, category_name: Option<&str>) -> String {
    let status_line = match ticket.status {
        TicketStatus::Open => "Open (unclaimed)".to_owned(),
        TicketStatus::Claimed => ticket.claimed_by.map_or_else(
            || "Claimed".to_owned(),
            |staff| format!("Claimed by <@{}>", staff.get()),
        ),
        TicketStatus::Closed => "Closed".to_owned(),
    };

    let mut body = format!(
        "**Subject:** {}\n**Requester:** <@{}>\n**Status:** {status_line}",
        ticket.subject,
        ticket.author_id.get(),
    );
    if let Some(cat) = category_name {
        let _ = write!(body, "\n**Category:** {cat}");
    }
    if let Some(parent_id) = ticket.parent_ticket_id {
        let _ = write!(
            body,
            "\n**Parent Ticket:** `{}` (depth {})",
            parent_id.get(),
            ticket.depth
        );
    }
    body
}

fn build_staff_bar_action_row(
    ticket: &Ticket,
    locale: Locale,
    translator: &Translator,
) -> Component {
    let tid = ticket.id.get();
    let is_open = ticket.status == TicketStatus::Open;
    let is_claimed = ticket.status == TicketStatus::Claimed;
    let is_closed = ticket.status == TicketStatus::Closed;

    let btn_claim = ButtonBuilder::new(ButtonStyle::Primary)
        .custom_id(format!("{CID_TICKET_BAR_PREFIX}claim:{tid}"))
        .label(truncate_chars(
            &tr(translator, locale, "ticket-btn-claim", None, "Claim"),
            80,
        ))
        .disabled(!is_open)
        .build();
    let btn_unclaim = ButtonBuilder::new(ButtonStyle::Secondary)
        .custom_id(format!("{CID_TICKET_BAR_PREFIX}unclaim:{tid}"))
        .label(truncate_chars(
            &tr(translator, locale, "ticket-btn-unclaim", None, "Unclaim"),
            80,
        ))
        .disabled(!is_claimed)
        .build();
    let btn_close = ButtonBuilder::new(ButtonStyle::Danger)
        .custom_id(format!("{CID_TICKET_BAR_PREFIX}close:{tid}"))
        .label(truncate_chars(
            &tr(translator, locale, "ticket-btn-close", None, "Close"),
            80,
        ))
        .disabled(is_closed)
        .build();
    let btn_reopen = ButtonBuilder::new(ButtonStyle::Success)
        .custom_id(format!("{CID_TICKET_BAR_PREFIX}reopen:{tid}"))
        .label(truncate_chars(
            &tr(translator, locale, "ticket-btn-reopen", None, "Reopen"),
            80,
        ))
        .disabled(!is_closed)
        .build();
    let btn_transcript = ButtonBuilder::new(ButtonStyle::Secondary)
        .custom_id(format!("{CID_TICKET_BAR_PREFIX}transcript:{tid}"))
        .label(truncate_chars(
            &tr(
                translator,
                locale,
                "ticket-btn-transcript",
                None,
                "Transcript",
            ),
            80,
        ))
        .build();

    ActionRowBuilder::new()
        .component(btn_claim)
        .component(btn_unclaim)
        .component(btn_close)
        .component(btn_reopen)
        .component(btn_transcript)
        .build()
        .into()
}

/// Builds a native Discord modal with `Subject`, `Description`, and up to 3 category
/// custom intake fields (at most 5 `Label` inputs total).
///
/// # Errors
///
/// Returns [`DiscordError::Validation`] if custom fields exceed `MAX_CUSTOM_FIELDS` or
/// fail Twilight V2 component validation.
pub fn build_open_ticket_modal(
    category: &TicketCategory,
) -> Result<InteractionResponse, DiscordError> {
    build_open_ticket_modal_with_parent(category, None)
}

/// Builds a native Discord ticket intake modal carrying an optional Discord category parent ID
/// in its `custom_id` (`v2:ticket:modal:open:<category_id>:<parent_category_id>`).
///
/// # Errors
///
/// Returns [`DiscordError::Validation`] if custom fields exceed `MAX_CUSTOM_FIELDS` or
/// fail Twilight V2 component validation.
pub fn build_open_ticket_modal_with_parent(
    category: &TicketCategory,
    parent_discord_category_id: Option<ChannelId>,
) -> Result<InteractionResponse, DiscordError> {
    if category.custom_fields.len() > MAX_CUSTOM_FIELDS {
        return Err(DiscordError::Validation(format!(
            "category exceeds maximum of {MAX_CUSTOM_FIELDS} custom fields"
        )));
    }

    let mut labels = Vec::with_capacity(2 + category.custom_fields.len());

    #[allow(deprecated)]
    let subject_input = Component::TextInput(TextInput {
        custom_id: MODAL_FIELD_SUBJECT.to_owned(),
        id: None,
        label: None,
        max_length: Some(200),
        min_length: Some(1),
        placeholder: Some("Brief summary of your request".to_owned()),
        required: Some(true),
        style: TextInputStyle::Short,
        value: None,
    });
    labels.push(Component::Label(
        LabelBuilder::new("Subject", subject_input).build(),
    ));

    #[allow(deprecated)]
    let desc_input = Component::TextInput(TextInput {
        custom_id: MODAL_FIELD_DESCRIPTION.to_owned(),
        id: None,
        label: None,
        max_length: Some(2000),
        min_length: Some(0),
        placeholder: Some("Share context, steps, or relevant IDs (optional)".to_owned()),
        required: Some(false),
        style: TextInputStyle::Paragraph,
        value: None,
    });
    labels.push(Component::Label(
        LabelBuilder::new("Description", desc_input).build(),
    ));

    for field in category.custom_fields.iter().take(MAX_CUSTOM_FIELDS) {
        let style = match field.style {
            CustomFieldStyle::Short => TextInputStyle::Short,
            CustomFieldStyle::Paragraph => TextInputStyle::Paragraph,
        };
        #[allow(deprecated)]
        let input = Component::TextInput(TextInput {
            custom_id: format!("{MODAL_FIELD_CUSTOM_PREFIX}{}", field.key),
            id: None,
            label: None,
            max_length: Some(field.max_length),
            min_length: Some(field.min_length),
            placeholder: field.placeholder.clone(),
            required: Some(field.required),
            style,
            value: None,
        });
        labels.push(Component::Label(
            LabelBuilder::new(truncate_chars(&field.label, 45), input).build(),
        ));
    }

    validate_v2_components(&labels)?;
    let custom_id = match parent_discord_category_id {
        Some(parent_id) => {
            format!(
                "{CID_TICKET_MODAL_OPEN_PREFIX}{}:{}",
                category.id.get(),
                parent_id.get()
            )
        }
        None => format!("{CID_TICKET_MODAL_OPEN_PREFIX}{}", category.id.get()),
    };
    Ok(ModalBuilder::new(custom_id, truncate_chars(&category.name, 45), labels).build())
}

/// Spawns the background ticket maintenance task running inactivity/timer sweeps,
/// orphaned channel reconciliation, and transcript retention purges until `shutdown`
/// receives `true`.
#[must_use]
pub fn spawn_ticket_maintenance(
    deps: BotDependencies,
    cache: Arc<DefaultInMemoryCache>,
    interval: Duration,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let service = match build_ticket_service(&deps) {
            Ok(svc) => svc,
            Err(err) => {
                tracing::warn!(error = %err, "ticket maintenance disabled: missing dependencies");
                return;
            }
        };

        let tick_every = if interval.is_zero() {
            Duration::from_secs(DEFAULT_MAINTENANCE_INTERVAL_SECS)
        } else {
            interval
        };
        let mut ticker = tokio::time::interval(tick_every);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        let mut reconciled_guilds: HashSet<u64> = HashSet::new();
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
                    run_maintenance_pass_tracking(&service, &cache, &mut reconciled_guilds).await;
                }
            }
        }
        tracing::info!("ticket maintenance worker stopped cleanly");
    })
}

async fn run_maintenance_pass_tracking(
    service: &TicketService,
    cache: &DefaultInMemoryCache,
    reconciled_guilds: &mut HashSet<u64>,
) {
    let now_ms = SystemClock.now_epoch_ms();
    let guild_ids: Vec<_> = cache.iter().guilds().map(|g| *g.key()).collect();
    if guild_ids.is_empty() {
        return;
    }
    for tw_gid in guild_ids {
        let Ok(guild_id) = GuildId::new(tw_gid.get()) else {
            continue;
        };
        let guild_name = resolve_guild_name(cache, tw_gid);
        if !reconciled_guilds.contains(&tw_gid.get()) {
            match service.reconcile_guild_tickets(guild_id, now_ms).await {
                Ok(_) => {
                    reconciled_guilds.insert(tw_gid.get());
                }
                Err(err) => {
                    tracing::warn!(error = %err, %guild_id, "ticket startup reconcile failed");
                }
            }
        }
        if let Err(err) = service
            .sweep_inactivity_and_timers(guild_id, &guild_name, now_ms)
            .await
        {
            tracing::warn!(error = %err, %guild_id, "ticket inactivity/timer sweep failed");
        }
        if let Err(err) = service
            .purge_expired_transcripts(guild_id, now_ms, DEFAULT_PURGE_BATCH_LIMIT)
            .await
        {
            tracing::warn!(error = %err, %guild_id, "ticket transcript purge failed");
        }
    }
}

/// Runs a single maintenance pass (optional orphan reconciliation + inactivity/timer sweep +
/// expired transcript retention purge) across all guilds currently known in `cache`.
pub async fn run_maintenance_pass(
    service: &TicketService,
    cache: &DefaultInMemoryCache,
    run_reconcile: bool,
) {
    let now_ms = SystemClock.now_epoch_ms();
    let guild_ids: Vec<_> = cache.iter().guilds().map(|g| *g.key()).collect();
    for tw_gid in guild_ids {
        let Ok(guild_id) = GuildId::new(tw_gid.get()) else {
            continue;
        };
        let guild_name = resolve_guild_name(cache, tw_gid);
        if run_reconcile && let Err(err) = service.reconcile_guild_tickets(guild_id, now_ms).await {
            tracing::warn!(error = %err, %guild_id, "ticket startup reconcile failed");
        }
        if let Err(err) = service
            .sweep_inactivity_and_timers(guild_id, &guild_name, now_ms)
            .await
        {
            tracing::warn!(error = %err, %guild_id, "ticket inactivity/timer sweep failed");
        }
        if let Err(err) = service
            .purge_expired_transcripts(guild_id, now_ms, DEFAULT_PURGE_BATCH_LIMIT)
            .await
        {
            tracing::warn!(error = %err, %guild_id, "ticket transcript purge failed");
        }
    }
}

async fn handle_panel(
    interaction: &Interaction,
    service: &TicketService,
    guild_id: GuildId,
    actor: &ActorAuthority,
    locale: Locale,
    deps: &BotDependencies,
    cmd: &TicketPanelCommand,
) -> Result<InteractionResponse, DiscordError> {
    let cfg = deps.guild_configs.get_or_default(guild_id).await?;
    authorize_permission(
        actor,
        PermissionKey::TicketsManage,
        cfg.moderator_role_id,
        &cfg.permission_roles,
    )?;

    let target_cid = cmd
        .channel
        .or_else(|| interaction_channel_id(interaction))
        .ok_or_else(|| DiscordError::Validation("missing target channel".to_owned()))?;
    let channel_id = ChannelId::new(target_cid.get())?;

    let categories = service.list_categories(guild_id).await?;
    let components = build_ticket_panel_components(
        &categories,
        cmd.title.as_deref(),
        cmd.description.as_deref(),
        locale,
        &deps.translator,
    )?;

    if cmd.channel.is_some() {
        if let Some(rest) = &deps.rest {
            rest.send_v2_components(channel_id, &components).await?;
            let confirm = build_accented_v2_components(
                None,
                &format!("Ticket panel posted in <#{}>.", channel_id.get()),
                NEBULOSA_SUCCESS_ACCENT_COLOR,
            )?;
            return v2_channel_response(confirm, true);
        }
        if Some(target_cid) != interaction_channel_id(interaction) {
            return Err(DiscordError::InvalidConfig(
                "discord REST adapter is not configured to post ticket panels to another channel"
                    .to_owned(),
            ));
        }
    }
    v2_channel_response(components, false)
}

async fn handle_open(
    service: &TicketService,
    guild_id: GuildId,
    actor: &ActorAuthority,
    locale: Locale,
    deps: &BotDependencies,
    cmd: &TicketOpenCommand,
) -> Result<InteractionResponse, DiscordError> {
    let categories = service.list_categories(guild_id).await?;
    let category = resolve_category(&categories, &cmd.category)?;

    let parent_discord_category_id = cmd
        .discord_category
        .map(|id| ChannelId::new(id.get()))
        .transpose()?;

    let Some(subject) = cmd
        .subject
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return build_open_ticket_modal_with_parent(&category, parent_discord_category_id);
    };

    open_root_and_respond(
        service,
        deps,
        locale,
        OpenRootTicketParams {
            guild_id,
            author_id: actor.user_id,
            category_id: category.id,
            subject: subject.to_owned(),
            description: cmd.description.clone(),
            custom_answers: Vec::new(),
            parent_discord_category_id,
        },
    )
    .await
}

async fn open_root_and_respond(
    service: &TicketService,
    deps: &BotDependencies,
    locale: Locale,
    params: OpenRootTicketParams,
) -> Result<InteractionResponse, DiscordError> {
    let outcome = match service.open_root_ticket(params).await {
        Ok(out) => out,
        Err(AppError::Domain(DomainError::Validation(ref msg))) => {
            if let Some((seq, cat_name)) = parse_duplicate_active_message(msg) {
                let seq_str = format!("{seq:04}");
                let mut args = FluentArgs::new();
                args.set("category", cat_name);
                args.set("ticket", seq_str.as_str());
                let body = tr(
                    &deps.translator,
                    locale,
                    "ticket-duplicate-active",
                    Some(&args),
                    &format!("You already have an active ticket in **{cat_name}** (#{seq_str})."),
                );
                let components =
                    build_accented_v2_components(None, &body, NEBULOSA_WARN_ACCENT_COLOR)?;
                return v2_channel_response(components, true);
            }
            return Err(DiscordError::Domain(DomainError::Validation(msg.clone())));
        }
        Err(err) => return Err(DiscordError::App(err)),
    };

    notify_new_ticket_channel(deps, &outcome, locale).await;
    render_ticket_opened_ephemeral(&outcome, locale, &deps.translator)
}

async fn handle_subticket(
    interaction: &Interaction,
    service: &TicketService,
    guild_id: GuildId,
    actor: &ActorAuthority,
    locale: Locale,
    deps: &BotDependencies,
    cmd: &TicketSubticketCommand,
) -> Result<InteractionResponse, DiscordError> {
    let parent_id = resolve_target_ticket_id(
        interaction,
        service,
        guild_id,
        cmd.parent_ticket_id.as_deref(),
    )
    .await?;
    let parent = service.get_ticket(guild_id, parent_id).await?;
    let parent_discord_category_id = cmd
        .discord_category
        .map(|id| ChannelId::new(id.get()))
        .transpose()?;

    let outcome = service
        .open_subticket(OpenSubticketParams {
            guild_id,
            actor,
            parent_ticket_id: parent.id,
            subject: cmd.subject.clone(),
            description: cmd.description.clone(),
            parent_discord_category_id,
        })
        .await?;

    notify_new_ticket_channel(deps, &outcome, locale).await;

    let seq = format!("{:04}", outcome.ticket.sequence_number);
    let parent_seq = format!("{:04}", parent.sequence_number);
    let mut args = FluentArgs::new();
    args.set("ticket", seq.as_str());
    args.set("parent", parent_seq.as_str());
    let mut body = tr(
        &deps.translator,
        locale,
        "ticket-subticket-created",
        Some(&args),
        &format!("Subticket **#{seq}** created under parent ticket **#{parent_seq}**."),
    );
    let _ = write!(body, "\nChannel: <#{}>", outcome.channel_id.get());

    let components = build_accented_v2_components(None, &body, NEBULOSA_SUCCESS_ACCENT_COLOR)?;
    v2_channel_response(components, true)
}

async fn handle_list(
    service: &TicketService,
    guild_id: GuildId,
    actor: &ActorAuthority,
    locale: Locale,
    deps: &BotDependencies,
    cmd: &TicketListCommand,
) -> Result<InteractionResponse, DiscordError> {
    let cfg = deps.guild_configs.get_or_default(guild_id).await?;
    let is_staff = authorize_permission(
        actor,
        PermissionKey::TicketsManage,
        cfg.moderator_role_id,
        &cfg.permission_roles,
    )
    .is_ok();
    let mine_only = cmd.mine_only.unwrap_or(!is_staff);

    let mut tickets = service.list_active_tickets(guild_id).await?;
    if mine_only || !is_staff {
        tickets.retain(|t| t.author_id == actor.user_id);
    }

    if tickets.is_empty() {
        let empty = tr(
            &deps.translator,
            locale,
            "ticket-list-empty",
            None,
            "No matching tickets found.",
        );
        let components = build_accented_v2_components(None, &empty, NEBULOSA_ACCENT_COLOR)?;
        return v2_channel_response(components, true);
    }

    let mut title_args = FluentArgs::new();
    title_args.set("count", i64::try_from(tickets.len()).unwrap_or(i64::MAX));
    let title = tr(
        &deps.translator,
        locale,
        "ticket-list-title",
        Some(&title_args),
        &format!("Tickets Overview ({})", tickets.len()),
    );

    let mut body = String::new();
    for t in tickets.iter().take(20) {
        let status = match t.status {
            TicketStatus::Open => "Open",
            TicketStatus::Claimed => "Claimed",
            TicketStatus::Closed => "Closed",
        };
        let chan = t
            .channel_id
            .map_or_else(|| "—".to_owned(), |c| format!("<#{}>", c.get()));
        let _ = writeln!(
            body,
            "• `#{:04}` [{status}] {chan} — {} (by <@{}>)",
            t.sequence_number,
            truncate_chars(&t.subject, 60),
            t.author_id.get(),
        );
    }
    let components = build_v2_status_components(&title, body.trim_end())?;
    v2_channel_response(components, true)
}

async fn handle_timer_group(
    interaction: &Interaction,
    service: &TicketService,
    guild_id: GuildId,
    actor: &ActorAuthority,
    locale: Locale,
    deps: &BotDependencies,
    group: TicketTimerGroup,
) -> Result<InteractionResponse, DiscordError> {
    match group {
        TicketTimerGroup::Set(cmd) => {
            let tid =
                resolve_target_ticket_id(interaction, service, guild_id, cmd.ticket_id.as_deref())
                    .await?;
            let delay_secs = parse_duration_secs(&cmd.duration)?;
            let human = format_duration_human(delay_secs);
            let _ticket = service
                .schedule_close(guild_id, tid, actor, delay_secs, cmd.reason)
                .await?;
            let mut args = FluentArgs::new();
            args.set("duration", human.as_str());
            let body = tr(
                &deps.translator,
                locale,
                "ticket-timer-scheduled",
                Some(&args),
                &format!("Automatic close scheduled in **{human}**."),
            );
            let components = build_accented_v2_components(None, &body, NEBULOSA_ACCENT_COLOR)?;
            v2_channel_response(components, false)
        }
        TicketTimerGroup::Cancel(cmd) => {
            let tid =
                resolve_target_ticket_id(interaction, service, guild_id, cmd.ticket_id.as_deref())
                    .await?;
            let ticket = service.cancel_scheduled_close(guild_id, tid, actor).await?;
            let seq = format!("{:04}", ticket.sequence_number);
            let mut args = FluentArgs::new();
            args.set("ticket", seq.as_str());
            let body = tr(
                &deps.translator,
                locale,
                "ticket-timer-cancelled",
                Some(&args),
                &format!("Automatic close cancelled on ticket **#{seq}**."),
            );
            let components =
                build_accented_v2_components(None, &body, NEBULOSA_SUCCESS_ACCENT_COLOR)?;
            v2_channel_response(components, false)
        }
    }
}

async fn handle_transfer(
    interaction: &Interaction,
    service: &TicketService,
    guild_id: GuildId,
    actor: &ActorAuthority,
    locale: Locale,
    deps: &BotDependencies,
    cmd: &TicketTransferCommand,
) -> Result<InteractionResponse, DiscordError> {
    let tid =
        resolve_target_ticket_id(interaction, service, guild_id, cmd.ticket_id.as_deref()).await?;
    let new_staff = UserId::new(cmd.user.get())?;
    let ticket = service.transfer(guild_id, tid, actor, new_staff).await?;
    let mut args = FluentArgs::new();
    let seq = format!("{:04}", ticket.sequence_number);
    let mention = format!("<@{}>", new_staff.get());
    args.set("ticket", seq.as_str());
    args.set("user", mention.as_str());
    let body = tr(
        &deps.translator,
        locale,
        "ticket-transferred",
        Some(&args),
        &format!("Ticket **#{seq}** transferred to **{mention}**."),
    );
    let components = build_accented_v2_components(None, &body, NEBULOSA_ACCENT_COLOR)?;
    v2_channel_response(components, false)
}

async fn handle_note_group(
    interaction: &Interaction,
    service: &TicketService,
    guild_id: GuildId,
    actor: &ActorAuthority,
    locale: Locale,
    deps: &BotDependencies,
    group: TicketNoteGroup,
) -> Result<InteractionResponse, DiscordError> {
    match group {
        TicketNoteGroup::Add(cmd) => {
            handle_note_add(interaction, service, guild_id, actor, locale, deps, &cmd).await
        }
        TicketNoteGroup::List(cmd) => {
            handle_note_list(interaction, service, guild_id, actor, locale, deps, &cmd).await
        }
        TicketNoteGroup::Delete(cmd) => {
            handle_note_delete(interaction, service, guild_id, actor, locale, deps, &cmd).await
        }
    }
}

async fn handle_note_add(
    interaction: &Interaction,
    service: &TicketService,
    guild_id: GuildId,
    actor: &ActorAuthority,
    locale: Locale,
    deps: &BotDependencies,
    cmd: &TicketNoteAddCommand,
) -> Result<InteractionResponse, DiscordError> {
    let tid =
        resolve_target_ticket_id(interaction, service, guild_id, cmd.ticket_id.as_deref()).await?;
    let note = service.add_note(guild_id, tid, actor, &cmd.content).await?;
    let ticket = service.get_ticket(guild_id, tid).await?;
    let seq = format!("{:04}", ticket.sequence_number);
    let mut args = FluentArgs::new();
    args.set("ticket", seq.as_str());
    let mut body = tr(
        &deps.translator,
        locale,
        "ticket-note-added",
        Some(&args),
        &format!("Internal note saved on ticket **#{seq}**."),
    );
    let _ = write!(body, "\nNote ID: `{}`", note.id);
    let components = build_accented_v2_components(None, &body, NEBULOSA_SUCCESS_ACCENT_COLOR)?;
    v2_channel_response(components, true)
}

async fn handle_note_list(
    interaction: &Interaction,
    service: &TicketService,
    guild_id: GuildId,
    actor: &ActorAuthority,
    locale: Locale,
    deps: &BotDependencies,
    cmd: &TicketNoteListCommand,
) -> Result<InteractionResponse, DiscordError> {
    let tid =
        resolve_target_ticket_id(interaction, service, guild_id, cmd.ticket_id.as_deref()).await?;
    let ticket = service.get_ticket(guild_id, tid).await?;
    let notes = service.list_notes(guild_id, tid, actor).await?;
    let seq = format!("{:04}", ticket.sequence_number);

    if notes.is_empty() {
        let mut args = FluentArgs::new();
        args.set("ticket", seq.as_str());
        let empty = tr(
            &deps.translator,
            locale,
            "ticket-notes-empty",
            Some(&args),
            &format!("No internal notes recorded for ticket #{seq}."),
        );
        let components = build_accented_v2_components(None, &empty, NEBULOSA_ACCENT_COLOR)?;
        return v2_channel_response(components, true);
    }

    let mut title_args = FluentArgs::new();
    title_args.set("ticket", seq.as_str());
    title_args.set("count", i64::try_from(notes.len()).unwrap_or(i64::MAX));
    let title = tr(
        &deps.translator,
        locale,
        "ticket-notes-title",
        Some(&title_args),
        &format!("Internal Staff Notes · #{seq} ({})", notes.len()),
    );

    let mut body = String::new();
    for n in &notes {
        let _ = writeln!(
            body,
            "• `{}` by <@{}>: {}",
            n.id,
            n.author_id.get(),
            truncate_chars(&n.content, 160),
        );
    }
    let components = build_v2_status_components(&title, body.trim_end())?;
    v2_channel_response(components, true)
}

async fn handle_note_delete(
    interaction: &Interaction,
    service: &TicketService,
    guild_id: GuildId,
    actor: &ActorAuthority,
    locale: Locale,
    deps: &BotDependencies,
    cmd: &TicketNoteDeleteCommand,
) -> Result<InteractionResponse, DiscordError> {
    let tid =
        resolve_target_ticket_id(interaction, service, guild_id, cmd.ticket_id.as_deref()).await?;
    let note_id =
        cmd.note_id.trim().parse::<u64>().map_err(|_| {
            DiscordError::Validation("note_id must be a positive integer".to_owned())
        })?;
    let deleted = service.delete_note(guild_id, tid, note_id, actor).await?;
    if !deleted {
        return Err(DiscordError::Validation(
            "note not found or only its original author can delete it".to_owned(),
        ));
    }
    let ticket = service.get_ticket(guild_id, tid).await?;
    let seq = format!("{:04}", ticket.sequence_number);
    let mut args = FluentArgs::new();
    args.set("ticket", seq.as_str());
    let body = tr(
        &deps.translator,
        locale,
        "ticket-note-deleted",
        Some(&args),
        &format!("Internal note deleted from ticket **#{seq}**."),
    );
    let components = build_accented_v2_components(None, &body, NEBULOSA_SUCCESS_ACCENT_COLOR)?;
    v2_channel_response(components, true)
}

async fn handle_category_group(
    service: &TicketService,
    guild_id: GuildId,
    actor: &ActorAuthority,
    locale: Locale,
    deps: &BotDependencies,
    group: TicketCategoryGroup,
) -> Result<InteractionResponse, DiscordError> {
    match group {
        TicketCategoryGroup::Upsert(cmd) => {
            handle_category_upsert(service, guild_id, actor, locale, deps, cmd).await
        }
        TicketCategoryGroup::Delete(cmd) => {
            handle_category_delete(service, guild_id, actor, locale, deps, &cmd).await
        }
        TicketCategoryGroup::List(_) => handle_category_list(service, guild_id).await,
    }
}

async fn handle_category_upsert(
    service: &TicketService,
    guild_id: GuildId,
    actor: &ActorAuthority,
    locale: Locale,
    deps: &BotDependencies,
    cmd: TicketCategoryUpsertCommand,
) -> Result<InteractionResponse, DiscordError> {
    let category_id = cmd
        .category_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::parse::<CategoryId>)
        .transpose()?;
    let mut custom_fields = Vec::new();
    for (idx, raw) in [cmd.field_1, cmd.field_2, cmd.field_3]
        .into_iter()
        .enumerate()
    {
        if let Some(spec) = raw.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            custom_fields.push(parse_custom_field_spec(idx + 1, spec)?);
        }
    }
    let position = i32::try_from(cmd.position.unwrap_or(0).clamp(-1000, 1000)).unwrap_or(0);
    let saved = service
        .upsert_category(
            guild_id,
            actor,
            UpsertCategoryInput {
                category_id,
                name: cmd.name,
                emoji: cmd.emoji,
                description: cmd.description,
                position,
                custom_fields,
            },
        )
        .await?;

    let mut args = FluentArgs::new();
    args.set("category", saved.name.as_str());
    let mut body = tr(
        &deps.translator,
        locale,
        "ticket-category-saved",
        Some(&args),
        &format!("Ticket category **{}** saved.", saved.name),
    );
    let _ = write!(
        body,
        "\nID: `{}` · Custom fields: {}/{MAX_CUSTOM_FIELDS}",
        saved.id.get(),
        saved.custom_fields.len()
    );
    let components = build_accented_v2_components(None, &body, NEBULOSA_SUCCESS_ACCENT_COLOR)?;
    v2_channel_response(components, true)
}

async fn handle_category_delete(
    service: &TicketService,
    guild_id: GuildId,
    actor: &ActorAuthority,
    locale: Locale,
    deps: &BotDependencies,
    cmd: &TicketCategoryDeleteCommand,
) -> Result<InteractionResponse, DiscordError> {
    let cid: CategoryId = cmd.category_id.parse()?;
    let deleted = service.delete_category(guild_id, actor, cid).await?;
    let id_str = cid.get().to_string();
    let mut args = FluentArgs::new();
    args.set("category", id_str.as_str());
    let (key, accent, fallback) = if deleted {
        (
            "ticket-category-deleted",
            NEBULOSA_SUCCESS_ACCENT_COLOR,
            format!("Ticket category **{id_str}** removed."),
        )
    } else {
        (
            "ticket-category-not-found",
            NEBULOSA_WARN_ACCENT_COLOR,
            format!("Ticket category **{id_str}** was not found."),
        )
    };
    let body = tr(&deps.translator, locale, key, Some(&args), &fallback);
    let components = build_accented_v2_components(None, &body, accent)?;
    v2_channel_response(components, true)
}

async fn handle_category_list(
    service: &TicketService,
    guild_id: GuildId,
) -> Result<InteractionResponse, DiscordError> {
    let categories = service.list_categories(guild_id).await?;
    if categories.is_empty() {
        let components = build_accented_v2_components(
            None,
            "No ticket categories configured yet. Use `/ticket category upsert` to add one.",
            NEBULOSA_ACCENT_COLOR,
        )?;
        return v2_channel_response(components, true);
    }
    let mut body = String::new();
    for cat in &categories {
        let badge = cat.emoji.as_deref().unwrap_or("🎫");
        let _ = writeln!(
            body,
            "• {badge} **{}** (`{}`) — {} custom field(s)",
            cat.name,
            cat.id.get(),
            cat.custom_fields.len(),
        );
    }
    let components = build_v2_status_components("Ticket Categories", body.trim_end())?;
    v2_channel_response(components, true)
}

async fn handle_category_edit(
    interaction: &Interaction,
    service: &TicketService,
    guild_id: GuildId,
    actor: &ActorAuthority,
    cmd: &TicketCategoryEditCommand,
) -> Result<InteractionResponse, DiscordError> {
    let tid =
        resolve_target_ticket_id(interaction, service, guild_id, cmd.ticket_id.as_deref()).await?;
    let outcome = service
        .edit_ticket_category(guild_id, tid, actor, &cmd.category)
        .await?;
    let seq = format!("{:04}", outcome.ticket.sequence_number);
    let mut body = format!(
        "🔄 Ticket **#{seq}** reassigned to category **{}** (`{}`).",
        outcome.category.name,
        outcome.category.id.get()
    );
    if let Some(new_name) = &outcome.renamed_channel_name {
        let _ = write!(body, "\nChannel renamed to `#{new_name}`.");
    }
    let components = build_accented_v2_components(None, &body, NEBULOSA_SUCCESS_ACCENT_COLOR)?;
    v2_channel_response(components, false)
}

async fn resolve_target_ticket_id(
    interaction: &Interaction,
    service: &TicketService,
    guild_id: GuildId,
    explicit_ticket_id: Option<&str>,
) -> Result<TicketId, DiscordError> {
    if let Some(raw) = explicit_ticket_id.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(raw.parse::<TicketId>()?);
    }
    let tw_cid = interaction_channel_id(interaction)
        .ok_or_else(|| DiscordError::Validation("missing channel context".to_owned()))?;
    let channel_id = ChannelId::new(tw_cid.get())?;
    let ticket = service.get_ticket_by_channel(guild_id, channel_id).await?;
    Ok(ticket.id)
}

fn resolve_category(
    categories: &[TicketCategory],
    query: &str,
) -> Result<TicketCategory, DiscordError> {
    let trimmed = query.trim();
    if let Ok(cid) = trimmed.parse::<CategoryId>()
        && let Some(found) = categories.iter().find(|c| c.id == cid)
    {
        return Ok(found.clone());
    }
    let needle = trimmed.to_ascii_lowercase();
    if let Some(found) = categories
        .iter()
        .find(|c| c.name.trim().to_ascii_lowercase() == needle)
    {
        return Ok(found.clone());
    }
    Err(DiscordError::Validation(format!(
        "ticket category `{trimmed}` not found"
    )))
}

fn parse_custom_field_spec(index: usize, spec: &str) -> Result<CustomFieldDef, DiscordError> {
    let (key, label) = if let Some((k, l)) = spec.split_once(':') {
        (k.trim().to_owned(), l.trim().to_owned())
    } else {
        (format!("field_{index}"), spec.trim().to_owned())
    };
    Ok(CustomFieldDef::new(
        key,
        label,
        None,
        false,
        0,
        500,
        CustomFieldStyle::Short,
    )?)
}

fn extract_modal_text_inputs(modal: &ModalInteractionData) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for comp in &modal.components {
        collect_modal_component(comp, &mut out);
    }
    out
}

fn collect_modal_component(comp: &ModalInteractionComponent, out: &mut Vec<(String, String)>) {
    match comp {
        ModalInteractionComponent::Label(label) => {
            collect_modal_component(&label.component, out);
        }
        ModalInteractionComponent::ActionRow(row) => {
            for child in &row.components {
                collect_modal_component(child, out);
            }
        }
        ModalInteractionComponent::TextInput(ti) => {
            out.push((ti.custom_id.clone(), ti.value.clone()));
        }
        _ => {}
    }
}

async fn notify_new_ticket_channel(
    deps: &BotDependencies,
    outcome: &OpenTicketOutcome,
    locale: Locale,
) {
    if let Some(rest) = &deps.rest {
        // Post intake summary and staff bar as separate messages so Claim/Unclaim/Close/Reopen
        // updates never overwrite submitted description or custom answers.
        match build_ticket_intake_components(outcome, locale, &deps.translator) {
            Ok(intake_components) => {
                if let Err(err) = rest
                    .send_v2_components(outcome.channel_id, &intake_components)
                    .await
                {
                    tracing::warn!(
                        error = %err,
                        channel_id = %outcome.channel_id,
                        "failed posting intake summary into newly opened ticket channel"
                    );
                }
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    channel_id = %outcome.channel_id,
                    "failed building intake summary for newly opened ticket channel"
                );
            }
        }
        match build_ticket_staff_bar_components(
            &outcome.ticket,
            Some(&outcome.category.name),
            locale,
            &deps.translator,
        ) {
            Ok(bar_components) => {
                if let Err(err) = rest
                    .send_v2_components(outcome.channel_id, &bar_components)
                    .await
                {
                    tracing::warn!(
                        error = %err,
                        channel_id = %outcome.channel_id,
                        "failed posting V2 staff bar into newly opened ticket channel"
                    );
                }
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    channel_id = %outcome.channel_id,
                    "failed building V2 staff bar for newly opened ticket channel"
                );
            }
        }
        return;
    }

    let Some(gateway) = &deps.gateway else {
        return;
    };
    let seq = format!("{:04}", outcome.ticket.sequence_number);
    let mut args = FluentArgs::new();
    args.set("ticket", seq.as_str());
    args.set("category", outcome.category.name.as_str());
    let mut msg = tr(
        &deps.translator,
        locale,
        "ticket-opened",
        Some(&args),
        &format!(
            "Ticket **#{seq}** created under **{}**. Please describe your issue clearly.",
            outcome.category.name
        ),
    );
    let _ = write!(
        msg,
        "\n<@{}> · **{}**",
        outcome.ticket.author_id.get(),
        outcome.ticket.subject
    );
    for (label, val) in &outcome.custom_answers {
        let _ = write!(msg, "\n• **{label}:** {}", truncate_chars(val, 400));
    }

    if let Err(err) = gateway
        .send_channel_message(outcome.ticket.guild_id, outcome.channel_id, &msg)
        .await
    {
        tracing::warn!(
            error = %err,
            channel_id = %outcome.channel_id,
            "failed sending welcome message into newly opened ticket channel"
        );
    }
}

fn render_ticket_opened_ephemeral(
    outcome: &OpenTicketOutcome,
    locale: Locale,
    translator: &Translator,
) -> Result<InteractionResponse, DiscordError> {
    let seq = format!("{:04}", outcome.ticket.sequence_number);
    let mut args = FluentArgs::new();
    args.set("ticket", seq.as_str());
    args.set("category", outcome.category.name.as_str());
    let mut body = tr(
        translator,
        locale,
        "ticket-opened",
        Some(&args),
        &format!(
            "Ticket **#{seq}** created under **{}**.",
            outcome.category.name
        ),
    );
    let _ = write!(body, "\nChannel: <#{}>", outcome.channel_id.get());
    let components = build_accented_v2_components(None, &body, NEBULOSA_SUCCESS_ACCENT_COLOR)?;
    v2_channel_response(components, true)
}

fn render_ticket_claimed(
    ticket: &Ticket,
    actor: &ActorAuthority,
    locale: Locale,
    translator: &Translator,
    ephemeral: bool,
) -> Result<InteractionResponse, DiscordError> {
    let seq = format!("{:04}", ticket.sequence_number);
    let mention = format!("<@{}>", actor.user_id.get());
    let mut args = FluentArgs::new();
    args.set("ticket", seq.as_str());
    args.set("user", mention.as_str());
    let body = tr(
        translator,
        locale,
        "ticket-claimed",
        Some(&args),
        &format!("Ticket **#{seq}** claimed by **{mention}**."),
    );
    let components = build_accented_v2_components(None, &body, NEBULOSA_SUCCESS_ACCENT_COLOR)?;
    v2_channel_response(components, ephemeral)
}

fn render_ticket_unclaimed(
    ticket: &Ticket,
    locale: Locale,
    translator: &Translator,
    ephemeral: bool,
) -> Result<InteractionResponse, DiscordError> {
    let seq = format!("{:04}", ticket.sequence_number);
    let mut args = FluentArgs::new();
    args.set("ticket", seq.as_str());
    let body = tr(
        translator,
        locale,
        "ticket-unclaimed",
        Some(&args),
        &format!("Ticket **#{seq}** unclaimed and returned to the queue."),
    );
    let components = build_accented_v2_components(None, &body, NEBULOSA_ACCENT_COLOR)?;
    v2_channel_response(components, ephemeral)
}

fn render_ticket_closed(
    ticket: &Ticket,
    locale: Locale,
    translator: &Translator,
    ephemeral: bool,
) -> Result<InteractionResponse, DiscordError> {
    let seq = format!("{:04}", ticket.sequence_number);
    let mut args = FluentArgs::new();
    args.set("ticket", seq.as_str());
    let body = tr(
        translator,
        locale,
        "ticket-closed",
        Some(&args),
        &format!("Ticket **#{seq}** closed and archived. Check your attached transcript."),
    );
    let components = build_accented_v2_components(None, &body, NEBULOSA_WARN_ACCENT_COLOR)?;
    v2_channel_response(components, ephemeral)
}

fn render_ticket_reopened(
    ticket: &Ticket,
    actor: &ActorAuthority,
    locale: Locale,
    translator: &Translator,
    ephemeral: bool,
) -> Result<InteractionResponse, DiscordError> {
    let seq = format!("{:04}", ticket.sequence_number);
    let mention = format!("<@{}>", actor.user_id.get());
    let mut args = FluentArgs::new();
    args.set("ticket", seq.as_str());
    args.set("user", mention.as_str());
    let body = tr(
        translator,
        locale,
        "ticket-reopened",
        Some(&args),
        &format!("Ticket **#{seq}** reopened by **{mention}**."),
    );
    let components = build_accented_v2_components(None, &body, NEBULOSA_SUCCESS_ACCENT_COLOR)?;
    v2_channel_response(components, ephemeral)
}

fn render_transcript_confirmation(
    ticket_id: TicketId,
    storage_key: &str,
    dm_delivered: bool,
    locale: Locale,
    translator: &Translator,
) -> Result<InteractionResponse, DiscordError> {
    let mut body = format!(
        "Transcript archived (`{storage_key}`) for ticket `{}`.\nDM delivery: {}",
        ticket_id.get(),
        if dm_delivered {
            "sent"
        } else {
            "skipped (DMs closed)"
        }
    );
    if let Ok(title) = translator.translate(locale, "ticket-btn-transcript", None) {
        body = format!("**{title}**\n{body}");
    }
    let components = build_accented_v2_components(None, &body, NEBULOSA_SUCCESS_ACCENT_COLOR)?;
    v2_channel_response(components, true)
}

fn build_accented_v2_components(
    title: Option<&str>,
    body: &str,
    accent_color: u32,
) -> Result<Vec<Component>, DiscordError> {
    let mut container = ContainerBuilder::new().accent_color(Some(accent_color));
    if let Some(title_text) = title
        && !title_text.trim().is_empty()
    {
        container = container.component(
            TextDisplayBuilder::new(truncate_chars(&format!("## {title_text}"), 2_000)).build(),
        );
        container = container.component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        );
    }
    container = container.component(TextDisplayBuilder::new(truncate_chars(body, 2_000)).build());
    let components = vec![Component::Container(container.build())];
    validate_v2_components(&components)?;
    Ok(components)
}
