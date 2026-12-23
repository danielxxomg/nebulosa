//! Support ticket lifecycle, inactivity sweep, self-healing, and HTML transcripts (Phase 6).

use std::collections::{BTreeSet, HashMap};
use std::fmt::{self, Write as _};
use std::io::{Read as _, Write as _};
use std::sync::{Arc, Mutex};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use nebulosa_domain::{
    ActorAuthority, CategoryId, ChannelId, CustomFieldDef, DomainError, GuildConfig, GuildId,
    InactivityStatus, Locale, MAX_SUBTICKET_DEPTH, PermissionKey, RoleId, ScheduledClose, Ticket,
    TicketCategory, TicketId, TicketNote, TicketStatus, UserId, authorize_permission,
};

use crate::{
    AppError, ArchivedMessage, AuditLogEntry, AuditLogRepo, CardDeliveryPort, ClockPort,
    CreateTicketChannelParams, DiscordGatewayPort, FluentArgs, GuildConfigService,
    TicketChannelPort, TicketRepo, TranscriptStore, Translator,
};

const MAX_TRANSCRIPT_FETCH_LIMIT: u16 = 500;
/// Maximum decompressed HTML transcript size accepted (`16 MiB`) to guard against gzip bombs.
pub const MAX_DECOMPRESSED_HTML_BYTES: u64 = 16 * 1024 * 1024;
const MS_PER_DAY: i64 = 86_400_000;
const DUPLICATE_ACTIVE_PREFIX: &str = "duplicate active ticket #";

fn next_record_id(now_ms: i64) -> u64 {
    crate::ids::next_monotonic_id(now_ms)
}

/// Parses a duplicate-active validation error formatted by [`TicketService::open_root_ticket`].
#[must_use]
pub fn parse_duplicate_active_message(message: &str) -> Option<(u64, &str)> {
    let rest = message.strip_prefix(DUPLICATE_ACTIVE_PREFIX)?;
    let (seq_raw, category_name) = rest.split_once(':')?;
    let seq = seq_raw.trim().parse::<u64>().ok()?;
    Some((seq, category_name.trim()))
}

/// Input parameters for creating or updating a [`TicketCategory`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpsertCategoryInput {
    /// Existing category ID to update, or `None` to allocate a new ID.
    pub category_id: Option<CategoryId>,
    /// Display name (`1..=100` chars).
    pub name: String,
    /// Optional emoji badge.
    pub emoji: Option<String>,
    /// Optional category description.
    pub description: Option<String>,
    /// Menu sort position.
    pub position: i32,
    /// Up to 3 validated custom intake fields.
    pub custom_fields: Vec<CustomFieldDef>,
}

/// Input parameters for opening a root support ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenRootTicketParams {
    /// Guild tenant ID.
    pub guild_id: GuildId,
    /// Ticket requester user ID.
    pub author_id: UserId,
    /// Target ticket category ID.
    pub category_id: CategoryId,
    /// Ticket subject (`1..=200` chars).
    pub subject: String,
    /// Optional initial issue description from modal or command.
    pub description: Option<String>,
    /// Optional custom intake field answers `(label, value)`.
    pub custom_answers: Vec<(String, String)>,
    /// Optional Discord category channel parent for the private text channel.
    pub parent_discord_category_id: Option<ChannelId>,
}

/// Input parameters for opening a subticket under an active parent ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenSubticketParams<'a> {
    /// Guild tenant ID.
    pub guild_id: GuildId,
    /// Actor opening the subticket (staff with `tickets.manage` or parent ticket author).
    pub actor: &'a ActorAuthority,
    /// Active parent ticket ID (`depth < 2`, `status != Closed`).
    pub parent_ticket_id: TicketId,
    /// Subticket subject (`1..=200` chars).
    pub subject: String,
    /// Optional initial description.
    pub description: Option<String>,
    /// Optional Discord category channel parent for the private text channel.
    pub parent_discord_category_id: Option<ChannelId>,
}

/// Outcome produced when opening a root ticket or subticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenTicketOutcome {
    /// Persisted ticket entity.
    pub ticket: Ticket,
    /// Resolved or inherited ticket category.
    pub category: TicketCategory,
    /// Newly created private Discord channel ID.
    pub channel_id: ChannelId,
    /// Submitted custom intake answers `(label, value)`.
    pub custom_answers: Vec<(String, String)>,
}

/// Outcome returned when closing a ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseTicketOutcome {
    /// Persisted closed ticket entity.
    pub ticket: Ticket,
    /// Transcript generation and delivery summary.
    pub transcript: TranscriptArchiveResult,
}

/// Outcome returned when reassigning an active ticket to another category.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditTicketCategoryOutcome {
    /// Updated ticket entity with new `category_id`.
    pub ticket: Ticket,
    /// Previous category ID before reassignment.
    pub previous_category_id: CategoryId,
    /// Target ticket category assigned to the ticket.
    pub category: TicketCategory,
    /// Sanitized Discord channel name if the best-effort rename succeeded.
    pub renamed_channel_name: Option<String>,
}

/// Result of rendering, compressing, storing, and delivering an HTML transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptArchiveResult {
    /// Storage key returned by [`TranscriptStore::save_compressed_html`].
    pub storage_key: String,
    /// Attachment filename (`ticket-0001-transcript.html.gz`).
    pub filename: String,
    /// Gzip-compressed self-contained HTML payload.
    pub compressed_bytes: Vec<u8>,
    /// Number of archived messages included in the transcript.
    pub message_count: usize,
    /// Whether DM delivery to the ticket author succeeded.
    pub dm_delivered: bool,
    /// Whether optional channel delivery succeeded.
    pub channel_delivered: bool,
}

/// Summary counters returned by [`TicketService::sweep_inactivity_and_timers`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TicketSweepReport {
    /// Active tickets inspected.
    pub scanned: usize,
    /// Active tickets closed by expired [`ScheduledClose`] timers.
    pub timers_closed: usize,
    /// Active tickets sent a `36h` inactivity warning during this sweep.
    pub inactivity_warned: usize,
    /// Active tickets auto-closed after `48h` of inactivity.
    pub inactivity_closed: usize,
    /// Tickets that encountered an error during processing.
    pub failed: usize,
}

/// Summary counters returned by [`TicketService::reconcile_guild_tickets`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReconcileReport {
    /// Active tickets checked against Discord.
    pub scanned: usize,
    /// Orphaned tickets closed because their Discord channel no longer existed.
    pub orphaned_closed: usize,
    /// Tickets whose channel existence check or DB update failed.
    pub failed: usize,
}

struct AuditEventParams<'a> {
    guild_id: GuildId,
    kind: &'a str,
    actor_id: Option<UserId>,
    target_user_id: Option<UserId>,
    channel_id: Option<ChannelId>,
    summary: String,
    details_json: Option<String>,
    now_ms: i64,
}

/// Application service orchestrating support tickets, categories, notes, timers,
/// inactivity sweeps, self-healing reconciliation, and compressed HTML transcripts.
#[derive(Clone)]
pub struct TicketService {
    guild_configs: Arc<GuildConfigService>,
    repo: Arc<dyn TicketRepo>,
    transcripts: Arc<dyn TranscriptStore>,
    channel_port: Arc<dyn TicketChannelPort>,
    card_delivery: Option<Arc<dyn CardDeliveryPort>>,
    gateway: Option<Arc<dyn DiscordGatewayPort>>,
    audit_repo: Option<Arc<dyn AuditLogRepo>>,
    translator: Arc<Translator>,
    clock: Arc<dyn ClockPort>,
    warned_activity: Arc<Mutex<HashMap<TicketId, i64>>>,
}

impl fmt::Debug for TicketService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TicketService")
            .field("has_card_delivery", &self.card_delivery.is_some())
            .field("has_gateway", &self.gateway.is_some())
            .field("has_audit_repo", &self.audit_repo.is_some())
            .finish_non_exhaustive()
    }
}

impl TicketService {
    /// Creates a new [`TicketService`].
    #[must_use]
    pub fn new(
        guild_configs: Arc<GuildConfigService>,
        repo: Arc<dyn TicketRepo>,
        transcripts: Arc<dyn TranscriptStore>,
        channel_port: Arc<dyn TicketChannelPort>,
        translator: Arc<Translator>,
        clock: Arc<dyn ClockPort>,
    ) -> Self {
        Self {
            guild_configs,
            repo,
            transcripts,
            channel_port,
            card_delivery: None,
            gateway: None,
            audit_repo: None,
            translator,
            clock,
            warned_activity: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Attaches [`CardDeliveryPort`] for V2 file/transcript DM & channel uploads.
    #[must_use]
    pub fn with_card_delivery(mut self, card_delivery: Arc<dyn CardDeliveryPort>) -> Self {
        self.card_delivery = Some(card_delivery);
        self
    }

    /// Attaches [`DiscordGatewayPort`] for channel inactivity warnings and close notices.
    #[must_use]
    pub fn with_gateway(mut self, gateway: Arc<dyn DiscordGatewayPort>) -> Self {
        self.gateway = Some(gateway);
        self
    }

    /// Attaches [`AuditLogRepo`] for structured ticket lifecycle audit records.
    #[must_use]
    pub fn with_audit_repo(mut self, audit_repo: Arc<dyn AuditLogRepo>) -> Self {
        self.audit_repo = Some(audit_repo);
        self
    }

    /// Lists configured ticket categories for `guild_id`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if storage access fails.
    pub async fn list_categories(
        &self,
        guild_id: GuildId,
    ) -> Result<Vec<TicketCategory>, AppError> {
        self.repo.list_categories(guild_id).await
    }

    /// Creates or updates a [`TicketCategory`], enforcing `tickets.manage` RBAC and
    /// `<= 3` custom intake fields.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, domain validation failure, or storage failure.
    pub async fn upsert_category(
        &self,
        guild_id: GuildId,
        actor: &ActorAuthority,
        input: UpsertCategoryInput,
    ) -> Result<TicketCategory, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        authorize_manage(actor, &cfg)?;

        if input.custom_fields.len() > usize::from(cfg.tickets.max_custom_fields) {
            return Err(AppError::Domain(DomainError::Validation(format!(
                "ticket category supports at most {} custom fields",
                cfg.tickets.max_custom_fields
            ))));
        }

        let now_ms = self.clock.now_epoch_ms();
        let category_id = match input.category_id {
            Some(id) => id,
            None => CategoryId::new(next_record_id(now_ms))?,
        };
        let category = TicketCategory::new(
            category_id,
            guild_id,
            input.name,
            normalize_optional_text(input.emoji),
            normalize_optional_text(input.description),
            input.position,
            input.custom_fields,
        )?;

        self.repo.upsert_category(&category).await?;
        self.record_audit(AuditEventParams {
            guild_id,
            kind: "ticket.category.upsert",
            actor_id: Some(actor.user_id),
            target_user_id: None,
            channel_id: None,
            summary: format!(
                "Saved ticket category '{}' ({})",
                category.name, category.id
            ),
            details_json: Some(
                serde_json::json!({
                    "category_id": category.id.get(),
                    "custom_fields": category.custom_fields.len(),
                    "position": category.position,
                })
                .to_string(),
            ),
            now_ms,
        })
        .await;

        Ok(category)
    }

    /// Deletes a ticket category belonging to `guild_id`, enforcing `tickets.manage`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial or storage failure.
    pub async fn delete_category(
        &self,
        guild_id: GuildId,
        actor: &ActorAuthority,
        category_id: CategoryId,
    ) -> Result<bool, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        authorize_manage(actor, &cfg)?;

        let deleted = self.repo.delete_category(guild_id, category_id).await?;
        if deleted {
            let now_ms = self.clock.now_epoch_ms();
            self.record_audit(AuditEventParams {
                guild_id,
                kind: "ticket.category.delete",
                actor_id: Some(actor.user_id),
                target_user_id: None,
                channel_id: None,
                summary: format!("Deleted ticket category {category_id}"),
                details_json: Some(
                    serde_json::json!({ "category_id": category_id.get() }).to_string(),
                ),
                now_ms,
            })
            .await;
        }
        Ok(deleted)
    }

    /// Opens a root support ticket after validating category existence, rejecting
    /// duplicate active tickets per `(guild_id, author_id, category_id)`, allocating
    /// a monotonic guild sequence number, creating the private channel, and persisting
    /// atomically (rolling back the Discord channel if DB persistence fails).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on duplicate active ticket, invalid category/subject,
    /// Discord channel creation failure, or storage failure.
    pub async fn open_root_ticket(
        &self,
        params: OpenRootTicketParams,
    ) -> Result<OpenTicketOutcome, AppError> {
        let cfg = self.guild_configs.get_or_default(params.guild_id).await?;
        let category = self
            .require_category_and_no_duplicate(
                params.guild_id,
                params.author_id,
                params.category_id,
            )
            .await?;

        let now_ms = self.clock.now_epoch_ms();
        let ticket_id = TicketId::new(next_record_id(now_ms))?;
        let _preview = Ticket::open_root(
            ticket_id,
            params.guild_id,
            params.category_id,
            None,
            params.author_id,
            1,
            &params.subject,
            now_ms,
        )?;

        let sequence = self.repo.next_sequence(params.guild_id).await?;
        let channel_name = format!("ticket-{sequence:04}");
        let topic = format!(
            "Ticket #{sequence:04} · {} · {}",
            category.name, params.subject
        );
        let reason = format!(
            "Support ticket #{sequence:04} opened by {}",
            params.author_id
        );
        let channel_id = self
            .allocate_private_channel(
                &cfg,
                params.guild_id,
                params.parent_discord_category_id,
                &channel_name,
                &topic,
                params.author_id,
                &reason,
            )
            .await?;

        let ticket = Ticket::open_root(
            ticket_id,
            params.guild_id,
            params.category_id,
            Some(channel_id),
            params.author_id,
            sequence,
            params.subject,
            now_ms,
        );
        let ticket = self.persist_opened_ticket(ticket, channel_id).await?;

        let mut custom_answers = params.custom_answers;
        if let Some(desc) = params
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            custom_answers.insert(0, ("Description".to_owned(), desc.to_owned()));
        }

        self.record_audit(AuditEventParams {
            guild_id: params.guild_id,
            kind: "ticket.open",
            actor_id: Some(params.author_id),
            target_user_id: Some(params.author_id),
            channel_id: Some(channel_id),
            summary: format!(
                "Opened ticket #{sequence:04} in '{}' ({})",
                category.name, ticket.subject
            ),
            details_json: Some(
                serde_json::json!({
                    "ticket_id": ticket.id.get(),
                    "sequence_number": sequence,
                    "category_id": category.id.get(),
                })
                .to_string(),
            ),
            now_ms,
        })
        .await;

        Ok(OpenTicketOutcome {
            ticket,
            category,
            channel_id,
            custom_answers,
        })
    }

    async fn require_category_and_no_duplicate(
        &self,
        guild_id: GuildId,
        author_id: UserId,
        category_id: CategoryId,
    ) -> Result<TicketCategory, AppError> {
        let categories = self.repo.list_categories(guild_id).await?;
        let category = categories
            .into_iter()
            .find(|c| c.id == category_id)
            .ok_or_else(|| {
                AppError::Domain(DomainError::Validation(format!(
                    "ticket category {category_id} not found"
                )))
            })?;

        if let Some(existing) = self
            .repo
            .find_active_by_author_and_category(guild_id, author_id, category_id)
            .await?
        {
            return Err(AppError::Domain(DomainError::Validation(format!(
                "{DUPLICATE_ACTIVE_PREFIX}{}:{}",
                existing.sequence_number, category.name
            ))));
        }
        Ok(category)
    }

    /// Opens a subticket under `parent_ticket_id`, verifying active parent (`!= Closed`),
    /// enforcing `depth < 2`, inheriting `parent.category_id`, creating the private channel,
    /// and rolling back the channel if persistence fails.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, closed parent, max depth exceeded,
    /// channel creation failure, or storage failure.
    pub async fn open_subticket(
        &self,
        params: OpenSubticketParams<'_>,
    ) -> Result<OpenTicketOutcome, AppError> {
        let cfg = self.guild_configs.get_or_default(params.guild_id).await?;
        let parent = self
            .repo
            .get_ticket(params.guild_id, params.parent_ticket_id)
            .await?
            .ok_or_else(|| {
                AppError::Domain(DomainError::Validation(
                    "parent ticket not found".to_owned(),
                ))
            })?;

        if parent.author_id != params.actor.user_id {
            authorize_manage(params.actor, &cfg)?;
        }

        let now_ms = self.clock.now_epoch_ms();
        let ticket_id = TicketId::new(next_record_id(now_ms))?;
        // Validate parent state, depth < MAX_SUBTICKET_DEPTH, and subject before sequence/channel allocation.
        let _preview = Ticket::open_subticket(
            ticket_id,
            &parent,
            None,
            params.actor.user_id,
            1,
            &params.subject,
            now_ms,
        )?;

        let category = self
            .resolve_category_or_placeholder(params.guild_id, parent.category_id)
            .await?;

        let sequence = self.repo.next_sequence(params.guild_id).await?;
        let channel_name = format!("subticket-{sequence:04}");
        let topic = format!(
            "Subticket #{sequence:04} (parent #{:04}) · {}",
            parent.sequence_number, params.subject
        );
        let reason = format!(
            "Subticket #{sequence:04} under #{} opened by {}",
            parent.sequence_number, params.actor.user_id
        );
        let channel_id = self
            .allocate_private_channel(
                &cfg,
                params.guild_id,
                params.parent_discord_category_id,
                &channel_name,
                &topic,
                params.actor.user_id,
                &reason,
            )
            .await?;

        let subticket = Ticket::open_subticket(
            ticket_id,
            &parent,
            Some(channel_id),
            params.actor.user_id,
            sequence,
            params.subject,
            now_ms,
        );
        let subticket = self.persist_opened_ticket(subticket, channel_id).await?;

        let mut custom_answers = Vec::new();
        if let Some(desc) = params
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            custom_answers.push(("Description".to_owned(), desc.to_owned()));
        }

        self.record_audit(AuditEventParams {
            guild_id: params.guild_id,
            kind: "ticket.subticket.open",
            actor_id: Some(params.actor.user_id),
            target_user_id: Some(parent.author_id),
            channel_id: Some(channel_id),
            summary: format!(
                "Opened subticket #{sequence:04} under parent #{:04} (depth {}/{MAX_SUBTICKET_DEPTH})",
                parent.sequence_number, subticket.depth
            ),
            details_json: Some(
                serde_json::json!({
                    "ticket_id": subticket.id.get(),
                    "parent_ticket_id": parent.id.get(),
                    "category_id": subticket.category_id.get(),
                    "depth": subticket.depth,
                })
                .to_string(),
            ),
            now_ms,
        })
        .await;

        Ok(OpenTicketOutcome {
            ticket: subticket,
            category,
            channel_id,
            custom_answers,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn allocate_private_channel(
        &self,
        cfg: &GuildConfig,
        guild_id: GuildId,
        parent_discord_category_id: Option<ChannelId>,
        channel_name: &str,
        topic: &str,
        author_id: UserId,
        reason: &str,
    ) -> Result<ChannelId, AppError> {
        let staff_roles = collect_staff_role_ids(cfg);
        self.channel_port
            .create_ticket_channel(CreateTicketChannelParams {
                guild_id,
                parent_category_id: parent_discord_category_id,
                channel_name,
                topic: Some(topic),
                author_id,
                staff_role_ids: &staff_roles,
                reason,
            })
            .await
    }

    async fn persist_opened_ticket(
        &self,
        ticket_res: Result<Ticket, DomainError>,
        channel_id: ChannelId,
    ) -> Result<Ticket, AppError> {
        let ticket = match ticket_res {
            Ok(t) => t,
            Err(err) => {
                let _ = self
                    .channel_port
                    .delete_channel(channel_id, "Rollback invalid ticket payload")
                    .await;
                return Err(AppError::Domain(err));
            }
        };
        if let Err(err) = self.repo.create_ticket(&ticket).await {
            if let Err(del_err) = self
                .channel_port
                .delete_channel(channel_id, "Rollback failed ticket DB persistence")
                .await
            {
                tracing::warn!(
                    error = %del_err,
                    %channel_id,
                    "failed rolling back ticket channel after DB error"
                );
            }
            return Err(err);
        }
        Ok(ticket)
    }

    async fn resolve_category_or_placeholder(
        &self,
        guild_id: GuildId,
        category_id: CategoryId,
    ) -> Result<TicketCategory, AppError> {
        let categories = self.repo.list_categories(guild_id).await?;
        Ok(categories
            .into_iter()
            .find(|c| c.id == category_id)
            .unwrap_or(TicketCategory {
                id: category_id,
                guild_id,
                name: format!("Category {category_id}"),
                emoji: None,
                description: None,
                position: 0,
                custom_fields: Vec::new(),
            }))
    }

    /// Loads a ticket strictly scoped to `guild_id`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on storage error or missing ticket.
    pub async fn get_ticket(
        &self,
        guild_id: GuildId,
        ticket_id: TicketId,
    ) -> Result<Ticket, AppError> {
        self.repo
            .get_ticket(guild_id, ticket_id)
            .await?
            .ok_or_else(|| AppError::Domain(DomainError::Validation("ticket not found".to_owned())))
    }

    /// Resolves a ticket associated with Discord `channel_id`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on storage error or missing ticket.
    pub async fn get_ticket_by_channel(
        &self,
        guild_id: GuildId,
        channel_id: ChannelId,
    ) -> Result<Ticket, AppError> {
        self.repo
            .get_ticket_by_channel(guild_id, channel_id)
            .await?
            .ok_or_else(|| {
                AppError::Domain(DomainError::Validation(
                    "no ticket is associated with this channel".to_owned(),
                ))
            })
    }

    /// Lists all active (`Open` or `Claimed`) tickets for `guild_id`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on storage error.
    pub async fn list_active_tickets(&self, guild_id: GuildId) -> Result<Vec<Ticket>, AppError> {
        self.repo.list_active_tickets(guild_id).await
    }

    /// Claims an `Open` ticket for `actor.user_id`, requiring `tickets.manage`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, invalid ticket state, or storage error.
    pub async fn claim(
        &self,
        guild_id: GuildId,
        ticket_id: TicketId,
        actor: &ActorAuthority,
    ) -> Result<Ticket, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        authorize_manage(actor, &cfg)?;

        let mut ticket = self.get_ticket(guild_id, ticket_id).await?;
        ticket.claim(actor.user_id)?;
        let now_ms = self.clock.now_epoch_ms();
        ticket.last_activity_epoch_ms = ticket.last_activity_epoch_ms.max(now_ms);
        self.repo.update_ticket(&ticket).await?;
        self.clear_warned_activity(ticket.id);

        self.record_audit(AuditEventParams {
            guild_id,
            kind: "ticket.claim",
            actor_id: Some(actor.user_id),
            target_user_id: Some(ticket.author_id),
            channel_id: ticket.channel_id,
            summary: format!("Claimed ticket #{:04}", ticket.sequence_number),
            details_json: Some(serde_json::json!({ "ticket_id": ticket.id.get() }).to_string()),
            now_ms,
        })
        .await;

        Ok(ticket)
    }

    /// Releases a `Claimed` ticket back to `Open`, requiring `tickets.manage`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, invalid ticket state, or storage error.
    pub async fn unclaim(
        &self,
        guild_id: GuildId,
        ticket_id: TicketId,
        actor: &ActorAuthority,
    ) -> Result<Ticket, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        authorize_manage(actor, &cfg)?;

        let mut ticket = self.get_ticket(guild_id, ticket_id).await?;
        ticket.unclaim()?;
        let now_ms = self.clock.now_epoch_ms();
        ticket.last_activity_epoch_ms = ticket.last_activity_epoch_ms.max(now_ms);
        self.repo.update_ticket(&ticket).await?;
        self.clear_warned_activity(ticket.id);

        self.record_audit(AuditEventParams {
            guild_id,
            kind: "ticket.unclaim",
            actor_id: Some(actor.user_id),
            target_user_id: Some(ticket.author_id),
            channel_id: ticket.channel_id,
            summary: format!("Unclaimed ticket #{:04}", ticket.sequence_number),
            details_json: Some(serde_json::json!({ "ticket_id": ticket.id.get() }).to_string()),
            now_ms,
        })
        .await;

        Ok(ticket)
    }

    /// Transfers an active ticket to `new_staff_id`, requiring `tickets.manage`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, closed ticket, or storage error.
    pub async fn transfer(
        &self,
        guild_id: GuildId,
        ticket_id: TicketId,
        actor: &ActorAuthority,
        new_staff_id: UserId,
    ) -> Result<Ticket, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        authorize_manage(actor, &cfg)?;

        let mut ticket = self.get_ticket(guild_id, ticket_id).await?;
        ticket.transfer(new_staff_id)?;
        let now_ms = self.clock.now_epoch_ms();
        ticket.last_activity_epoch_ms = ticket.last_activity_epoch_ms.max(now_ms);
        self.repo.update_ticket(&ticket).await?;
        self.clear_warned_activity(ticket.id);

        self.record_audit(AuditEventParams {
            guild_id,
            kind: "ticket.transfer",
            actor_id: Some(actor.user_id),
            target_user_id: Some(new_staff_id),
            channel_id: ticket.channel_id,
            summary: format!(
                "Transferred ticket #{:04} to {new_staff_id}",
                ticket.sequence_number
            ),
            details_json: Some(
                serde_json::json!({
                    "ticket_id": ticket.id.get(),
                    "new_staff_id": new_staff_id.get(),
                })
                .to_string(),
            ),
            now_ms,
        })
        .await;

        Ok(ticket)
    }

    /// Reassigns an active ticket to `new_category_name_or_id`, enforcing `tickets.manage`,
    /// rejecting closed or same-category reassignments, enforcing the 1-active-ticket-per-category
    /// invariant for `ticket.author_id`, persisting atomically, performing a best-effort Discord
    /// channel rename (`cat-slug-seq`), and recording a `"ticket.category_edit"` audit log.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, closed/missing ticket, unknown/same category,
    /// duplicate active ticket in target category, or storage failure.
    pub async fn edit_ticket_category(
        &self,
        guild_id: GuildId,
        ticket_id: TicketId,
        actor: &ActorAuthority,
        new_category_name_or_id: &str,
    ) -> Result<EditTicketCategoryOutcome, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        authorize_manage(actor, &cfg)?;

        let mut ticket = self.get_ticket(guild_id, ticket_id).await?;
        if ticket.status == TicketStatus::Closed {
            return Err(AppError::Domain(DomainError::Validation(
                "cannot edit category of a closed ticket".to_owned(),
            )));
        }

        let trimmed = new_category_name_or_id.trim();
        if trimmed.is_empty() {
            return Err(AppError::Domain(DomainError::Validation(
                "target category cannot be empty".to_owned(),
            )));
        }

        let categories = self.repo.list_categories(guild_id).await?;
        let target_category = resolve_category_match(&categories, trimmed).ok_or_else(|| {
            AppError::Domain(DomainError::Validation(format!(
                "ticket category '{trimmed}' not found"
            )))
        })?;

        if target_category.id == ticket.category_id {
            return Err(AppError::Domain(DomainError::Validation(format!(
                "ticket is already assigned to category '{}'",
                target_category.name
            ))));
        }

        if let Some(existing) = self
            .repo
            .find_active_by_author_and_category(guild_id, ticket.author_id, target_category.id)
            .await?
            && existing.id != ticket.id
        {
            return Err(AppError::Domain(DomainError::Validation(format!(
                "{DUPLICATE_ACTIVE_PREFIX}{}:{}",
                existing.sequence_number, target_category.name
            ))));
        }

        let previous_category_id = ticket.category_id;
        let now_ms = self.clock.now_epoch_ms();
        ticket.category_id = target_category.id;
        ticket.last_activity_epoch_ms = ticket.last_activity_epoch_ms.max(now_ms);
        self.repo.update_ticket(&ticket).await?;
        self.clear_warned_activity(ticket.id);

        let mut renamed_channel_name = None;
        if let Some(cid) = ticket.channel_id {
            let new_name =
                sanitize_ticket_channel_name(&target_category.name, ticket.sequence_number);
            let reason = format!(
                "Ticket #{:04} category changed to '{}'",
                ticket.sequence_number, target_category.name
            );
            match self
                .channel_port
                .rename_channel(cid, &new_name, &reason)
                .await
            {
                Ok(()) => renamed_channel_name = Some(new_name),
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        %cid,
                        %new_name,
                        "best-effort ticket channel rename failed; continuing"
                    );
                }
            }
        }

        self.record_audit(AuditEventParams {
            guild_id,
            kind: "ticket.category_edit",
            actor_id: Some(actor.user_id),
            target_user_id: Some(ticket.author_id),
            channel_id: ticket.channel_id,
            summary: format!(
                "Reassigned ticket #{:04} to category '{}' ({})",
                ticket.sequence_number, target_category.name, target_category.id
            ),
            details_json: Some(
                serde_json::json!({
                    "ticket_id": ticket.id.get(),
                    "previous_category_id": previous_category_id.get(),
                    "new_category_id": target_category.id.get(),
                    "new_category_name": target_category.name,
                    "renamed_channel_name": renamed_channel_name,
                })
                .to_string(),
            ),
            now_ms,
        })
        .await;

        Ok(EditTicketCategoryOutcome {
            ticket,
            previous_category_id,
            category: target_category,
            renamed_channel_name,
        })
    }

    /// Closes an active ticket (authorized for ticket author or `tickets.manage` staff),
    /// generates and archives its self-contained compressed HTML transcript, attempts DM
    /// delivery gracefully, updates storage, and locks or deletes the ticket channel.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, already-closed state, or storage failure.
    pub async fn close(
        &self,
        guild_id: GuildId,
        ticket_id: TicketId,
        actor: &ActorAuthority,
        guild_name: &str,
        reason: Option<&str>,
        delete_channel: bool,
    ) -> Result<CloseTicketOutcome, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        let mut ticket = self.get_ticket(guild_id, ticket_id).await?;
        if ticket.author_id != actor.user_id {
            authorize_manage(actor, &cfg)?;
        }

        let now_ms = self.clock.now_epoch_ms();
        ticket.close(now_ms)?;

        let transcript = self
            .archive_and_send_transcript_with_cfg(
                &ticket,
                &cfg,
                guild_name,
                reason,
                cfg.audit_log_channel_id,
            )
            .await?;

        self.repo.update_ticket(&ticket).await?;
        self.clear_warned_activity(ticket.id);

        if let Some(cid) = ticket.channel_id {
            let ch_reason = reason
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Ticket closed");
            let op_res = if delete_channel {
                self.channel_port.delete_channel(cid, ch_reason).await
            } else {
                self.channel_port
                    .set_channel_locked(guild_id, cid, true, ch_reason)
                    .await
            };
            if let Err(err) = op_res {
                tracing::warn!(
                    error = %err,
                    %cid,
                    delete_channel,
                    "failed updating Discord ticket channel on close"
                );
            }
        }

        self.record_audit(AuditEventParams {
            guild_id,
            kind: "ticket.close",
            actor_id: Some(actor.user_id),
            target_user_id: Some(ticket.author_id),
            channel_id: ticket.channel_id,
            summary: format!("Closed ticket #{:04}", ticket.sequence_number),
            details_json: Some(
                serde_json::json!({
                    "ticket_id": ticket.id.get(),
                    "storage_key": transcript.storage_key,
                    "dm_delivered": transcript.dm_delivered,
                    "delete_channel": delete_channel,
                })
                .to_string(),
            ),
            now_ms,
        })
        .await;

        Ok(CloseTicketOutcome { ticket, transcript })
    }

    /// Reopens a closed ticket into `Open` state, requiring `tickets.manage`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, non-closed state, or storage failure.
    pub async fn reopen(
        &self,
        guild_id: GuildId,
        ticket_id: TicketId,
        actor: &ActorAuthority,
    ) -> Result<Ticket, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        authorize_manage(actor, &cfg)?;

        let mut ticket = self.get_ticket(guild_id, ticket_id).await?;
        let now_ms = self.clock.now_epoch_ms();
        ticket.reopen(now_ms)?;
        self.repo.update_ticket(&ticket).await?;
        self.clear_warned_activity(ticket.id);

        if let Some(cid) = ticket.channel_id
            && let Err(err) = self
                .channel_port
                .set_channel_locked(guild_id, cid, false, "Ticket reopened")
                .await
        {
            tracing::warn!(error = %err, %cid, "failed unlocking Discord ticket channel on reopen");
        }

        self.record_audit(AuditEventParams {
            guild_id,
            kind: "ticket.reopen",
            actor_id: Some(actor.user_id),
            target_user_id: Some(ticket.author_id),
            channel_id: ticket.channel_id,
            summary: format!("Reopened ticket #{:04}", ticket.sequence_number),
            details_json: Some(serde_json::json!({ "ticket_id": ticket.id.get() }).to_string()),
            now_ms,
        })
        .await;

        Ok(ticket)
    }

    /// Adds an internal staff note to `ticket_id`, enforcing `tickets.manage` and
    /// `MAX_NOTES_PER_TICKET = 50`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, missing ticket, note limit overflow,
    /// empty content, or storage failure.
    pub async fn add_note(
        &self,
        guild_id: GuildId,
        ticket_id: TicketId,
        actor: &ActorAuthority,
        content: &str,
    ) -> Result<TicketNote, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        authorize_manage(actor, &cfg)?;

        let ticket = self.get_ticket(guild_id, ticket_id).await?;
        let existing = self.repo.list_notes(guild_id, ticket.id).await?;
        let now_ms = self.clock.now_epoch_ms();
        let note_id = next_record_id(now_ms);
        let note = TicketNote::new(
            note_id,
            ticket.id,
            guild_id,
            actor.user_id,
            content,
            existing.len(),
            now_ms,
        )?;
        self.repo.add_note(&note).await?;

        self.record_audit(AuditEventParams {
            guild_id,
            kind: "ticket.note.add",
            actor_id: Some(actor.user_id),
            target_user_id: Some(ticket.author_id),
            channel_id: ticket.channel_id,
            summary: format!(
                "Added internal note to ticket #{:04}",
                ticket.sequence_number
            ),
            details_json: Some(
                serde_json::json!({
                    "ticket_id": ticket.id.get(),
                    "note_id": note.id,
                })
                .to_string(),
            ),
            now_ms,
        })
        .await;

        Ok(note)
    }

    /// Lists internal staff notes on `ticket_id`, requiring `tickets.manage`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, missing ticket, or storage error.
    pub async fn list_notes(
        &self,
        guild_id: GuildId,
        ticket_id: TicketId,
        actor: &ActorAuthority,
    ) -> Result<Vec<TicketNote>, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        authorize_manage(actor, &cfg)?;
        let _ticket = self.get_ticket(guild_id, ticket_id).await?;
        self.repo.list_notes(guild_id, ticket_id).await
    }

    /// Deletes an internal staff note strictly authored by `actor.user_id`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial or storage error.
    pub async fn delete_note(
        &self,
        guild_id: GuildId,
        ticket_id: TicketId,
        note_id: u64,
        actor: &ActorAuthority,
    ) -> Result<bool, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        authorize_manage(actor, &cfg)?;

        let deleted = self
            .repo
            .delete_note(guild_id, ticket_id, note_id, actor.user_id)
            .await?;
        if deleted {
            let now_ms = self.clock.now_epoch_ms();
            self.record_audit(AuditEventParams {
                guild_id,
                kind: "ticket.note.delete",
                actor_id: Some(actor.user_id),
                target_user_id: None,
                channel_id: None,
                summary: format!("Deleted internal note {note_id} from ticket {ticket_id}"),
                details_json: Some(
                    serde_json::json!({
                        "ticket_id": ticket_id.get(),
                        "note_id": note_id,
                    })
                    .to_string(),
                ),
                now_ms,
            })
            .await;
        }
        Ok(deleted)
    }

    /// Schedules an automatic close timer on an active ticket (`/ticket timer set`).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, zero delay, closed ticket, or storage failure.
    pub async fn schedule_close(
        &self,
        guild_id: GuildId,
        ticket_id: TicketId,
        actor: &ActorAuthority,
        delay_secs: u64,
        reason: Option<String>,
    ) -> Result<Ticket, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        authorize_manage(actor, &cfg)?;
        if delay_secs == 0 {
            return Err(AppError::Domain(DomainError::Validation(
                "timer duration must be greater than zero".to_owned(),
            )));
        }

        let mut ticket = self.get_ticket(guild_id, ticket_id).await?;
        if ticket.status == TicketStatus::Closed {
            return Err(AppError::Domain(DomainError::Validation(
                "cannot schedule close on a closed ticket".to_owned(),
            )));
        }

        let now_ms = self.clock.now_epoch_ms();
        let delay_ms = i64::try_from(delay_secs)
            .unwrap_or(i64::MAX / 1_000)
            .saturating_mul(1_000);
        ticket.scheduled_close = Some(ScheduledClose {
            scheduled_by: actor.user_id,
            execute_at_epoch_ms: now_ms.saturating_add(delay_ms),
            reason: normalize_optional_text(reason),
        });
        self.repo.update_ticket(&ticket).await?;

        self.record_audit(AuditEventParams {
            guild_id,
            kind: "ticket.timer.set",
            actor_id: Some(actor.user_id),
            target_user_id: Some(ticket.author_id),
            channel_id: ticket.channel_id,
            summary: format!(
                "Scheduled close for ticket #{:04} in {delay_secs}s",
                ticket.sequence_number
            ),
            details_json: Some(
                serde_json::json!({
                    "ticket_id": ticket.id.get(),
                    "delay_secs": delay_secs,
                })
                .to_string(),
            ),
            now_ms,
        })
        .await;

        Ok(ticket)
    }

    /// Cancels a pending scheduled close timer (`/ticket timer cancel`).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, missing active timer, or storage error.
    pub async fn cancel_scheduled_close(
        &self,
        guild_id: GuildId,
        ticket_id: TicketId,
        actor: &ActorAuthority,
    ) -> Result<Ticket, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        authorize_manage(actor, &cfg)?;

        let mut ticket = self.get_ticket(guild_id, ticket_id).await?;
        if ticket.status == TicketStatus::Closed {
            return Err(AppError::Domain(DomainError::Validation(
                "cannot cancel timer on a closed ticket".to_owned(),
            )));
        }
        if ticket.scheduled_close.is_none() {
            return Err(AppError::Domain(DomainError::Validation(
                "ticket has no scheduled close timer".to_owned(),
            )));
        }

        ticket.scheduled_close = None;
        self.repo.update_ticket(&ticket).await?;

        let now_ms = self.clock.now_epoch_ms();
        self.record_audit(AuditEventParams {
            guild_id,
            kind: "ticket.timer.cancel",
            actor_id: Some(actor.user_id),
            target_user_id: Some(ticket.author_id),
            channel_id: ticket.channel_id,
            summary: format!(
                "Cancelled scheduled close for ticket #{:04}",
                ticket.sequence_number
            ),
            details_json: Some(serde_json::json!({ "ticket_id": ticket.id.get() }).to_string()),
            now_ms,
        })
        .await;

        Ok(ticket)
    }

    /// Updates `last_activity_epoch_ms` when new activity occurs in a ticket channel,
    /// resetting any prior `36h` inactivity warning latch.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on storage error.
    pub async fn touch_activity(
        &self,
        guild_id: GuildId,
        channel_id: ChannelId,
        now_ms: i64,
    ) -> Result<Option<Ticket>, AppError> {
        let Some(mut ticket) = self
            .repo
            .get_ticket_by_channel(guild_id, channel_id)
            .await?
        else {
            return Ok(None);
        };
        if ticket.status == TicketStatus::Closed {
            return Ok(None);
        }
        if now_ms > ticket.last_activity_epoch_ms {
            ticket.last_activity_epoch_ms = now_ms;
            self.repo.update_ticket(&ticket).await?;
            self.clear_warned_activity(ticket.id);
        }
        Ok(Some(ticket))
    }

    /// Evaluates scheduled close timers and `36h` warning / `48h` auto-close inactivity
    /// thresholds across all active tickets in `guild_id`.
    ///
    /// Guarantees at most one warning per `last_activity_epoch_ms` watermark so repeated
    /// sweeps never spam the ticket channel.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] only if loading guild config or listing active tickets fails.
    pub async fn sweep_inactivity_and_timers(
        &self,
        guild_id: GuildId,
        guild_name: &str,
        now_ms: i64,
    ) -> Result<TicketSweepReport, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        let active = self.repo.list_active_tickets(guild_id).await?;
        let mut report = TicketSweepReport {
            scanned: active.len(),
            ..TicketSweepReport::default()
        };

        for mut ticket in active {
            self.process_ticket_sweep_item(&mut ticket, &cfg, guild_name, now_ms, &mut report)
                .await;
        }

        Ok(report)
    }

    async fn process_ticket_sweep_item(
        &self,
        ticket: &mut Ticket,
        cfg: &GuildConfig,
        guild_name: &str,
        now_ms: i64,
        report: &mut TicketSweepReport,
    ) {
        if let Some(sched) = ticket.scheduled_close.clone()
            && now_ms >= sched.execute_at_epoch_ms
        {
            let close_reason = sched.reason.as_deref().or(Some("Scheduled close timer"));
            match self
                .execute_auto_close(
                    ticket,
                    cfg,
                    guild_name,
                    close_reason,
                    "ticket.timer.executed",
                    now_ms,
                )
                .await
            {
                Ok(()) => report.timers_closed += 1,
                Err(err) => {
                    tracing::warn!(error = %err, ticket_id = %ticket.id, "scheduled close failed");
                    report.failed += 1;
                }
            }
            return;
        }

        match ticket.evaluate_inactivity(now_ms, &cfg.tickets) {
            InactivityStatus::ShouldClose => {
                self.notify_inactivity_close(ticket, cfg).await;
                match self
                    .execute_auto_close(
                        ticket,
                        cfg,
                        guild_name,
                        Some("Closed after 48h inactivity"),
                        "ticket.inactivity.close",
                        now_ms,
                    )
                    .await
                {
                    Ok(()) => report.inactivity_closed += 1,
                    Err(err) => {
                        tracing::warn!(error = %err, ticket_id = %ticket.id, "inactivity auto-close failed");
                        report.failed += 1;
                    }
                }
            }
            InactivityStatus::ShouldWarn => {
                self.maybe_send_inactivity_warn(ticket, cfg, report).await;
            }
            InactivityStatus::Active => {}
        }
    }

    async fn notify_inactivity_close(&self, ticket: &Ticket, cfg: &GuildConfig) {
        let (Some(gateway), Some(cid)) = (&self.gateway, ticket.channel_id) else {
            return;
        };
        let mut args = FluentArgs::new();
        args.set("ticket", format!("{:04}", ticket.sequence_number));
        let msg = tr(
            &self.translator,
            cfg.locale,
            "ticket-inactive-close",
            Some(&args),
            &format!(
                "Ticket **#{:04}** closed automatically after 48 hours of inactivity.",
                ticket.sequence_number
            ),
        );
        if let Err(err) = gateway
            .send_channel_message(ticket.guild_id, cid, &msg)
            .await
        {
            tracing::warn!(error = %err, %cid, "failed sending inactivity close notice");
        }
    }

    async fn maybe_send_inactivity_warn(
        &self,
        ticket: &Ticket,
        cfg: &GuildConfig,
        report: &mut TicketSweepReport,
    ) {
        if self.already_warned_for(ticket) {
            return;
        }
        let sent_ok = if let (Some(gateway), Some(cid)) = (&self.gateway, ticket.channel_id) {
            let msg = tr(
                &self.translator,
                cfg.locale,
                "ticket-inactive-warn",
                None,
                "This ticket has been inactive for 36 hours. Reply soon or it will close automatically in 12 hours.",
            );
            match gateway
                .send_channel_message(ticket.guild_id, cid, &msg)
                .await
            {
                Ok(_) => true,
                Err(err) => {
                    tracing::warn!(error = %err, %cid, "failed sending 36h inactivity warning");
                    report.failed += 1;
                    false
                }
            }
        } else {
            true
        };
        if sent_ok {
            self.mark_warned_activity(ticket);
            report.inactivity_warned += 1;
        }
    }

    /// Generates a self-contained dark-theme HTML transcript, compresses it with Gzip,
    /// stores it via [`TranscriptStore`], DMs the ticket author gracefully (ignoring DM-closed
    /// errors), and optionally posts to `deliver_channel_id`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] only if compression or [`TranscriptStore::save_compressed_html`] fails.
    pub async fn archive_and_send_transcript(
        &self,
        ticket: &Ticket,
        guild_name: &str,
        close_reason: Option<&str>,
        deliver_channel_id: Option<ChannelId>,
    ) -> Result<TranscriptArchiveResult, AppError> {
        let cfg = self.guild_configs.get_or_default(ticket.guild_id).await?;
        self.archive_and_send_transcript_with_cfg(
            ticket,
            &cfg,
            guild_name,
            close_reason,
            deliver_channel_id,
        )
        .await
    }

    /// Authorizes either the ticket author or `tickets.manage` staff and runs
    /// [`Self::archive_and_send_transcript`].
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, missing ticket, or transcript storage failure.
    pub async fn request_transcript(
        &self,
        guild_id: GuildId,
        ticket_id: TicketId,
        actor: &ActorAuthority,
        guild_name: &str,
        deliver_channel_id: Option<ChannelId>,
    ) -> Result<TranscriptArchiveResult, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        let ticket = self.get_ticket(guild_id, ticket_id).await?;
        if ticket.author_id != actor.user_id {
            authorize_manage(actor, &cfg)?;
        }
        self.archive_and_send_transcript_with_cfg(
            &ticket,
            &cfg,
            guild_name,
            None,
            deliver_channel_id,
        )
        .await
    }

    /// Startup self-healing integrity sweep: verifies that active tickets in `guild_id`
    /// still have live Discord channels, cleanly closing orphaned DB rows whose channels
    /// were deleted while offline.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if listing active tickets fails.
    pub async fn reconcile_guild_tickets(
        &self,
        guild_id: GuildId,
        now_ms: i64,
    ) -> Result<ReconcileReport, AppError> {
        let active = self.repo.list_active_tickets(guild_id).await?;
        let mut report = ReconcileReport {
            scanned: active.len(),
            ..ReconcileReport::default()
        };

        for mut ticket in active {
            let Some(cid) = ticket.channel_id else {
                continue;
            };
            match self.channel_port.channel_exists(cid).await {
                Ok(true) => {}
                Ok(false) => {
                    if let Err(err) = ticket.close(now_ms) {
                        tracing::warn!(error = %err, ticket_id = %ticket.id, "failed closing orphan ticket");
                        report.failed += 1;
                        continue;
                    }
                    if let Err(err) = self.repo.update_ticket(&ticket).await {
                        tracing::warn!(error = %err, ticket_id = %ticket.id, "failed persisting orphan ticket closure");
                        report.failed += 1;
                        continue;
                    }
                    self.clear_warned_activity(ticket.id);
                    self.record_audit(AuditEventParams {
                        guild_id,
                        kind: "ticket.reconcile.orphan_closed",
                        actor_id: None,
                        target_user_id: Some(ticket.author_id),
                        channel_id: Some(cid),
                        summary: format!(
                            "Self-healed orphaned ticket #{:04} (channel {cid} missing)",
                            ticket.sequence_number
                        ),
                        details_json: Some(
                            serde_json::json!({
                                "ticket_id": ticket.id.get(),
                                "channel_id": cid.get(),
                            })
                            .to_string(),
                        ),
                        now_ms,
                    })
                    .await;
                    report.orphaned_closed += 1;
                }
                Err(err) => {
                    tracing::warn!(error = %err, %cid, "failed checking ticket channel existence");
                    report.failed += 1;
                }
            }
        }

        Ok(report)
    }

    /// Purges expired transcript records older than `cfg.tickets.retention_days`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if loading guild config or purging fails.
    pub async fn purge_expired_transcripts(
        &self,
        guild_id: GuildId,
        now_ms: i64,
        limit: u32,
    ) -> Result<u64, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        let retention_ms = i64::from(cfg.tickets.retention_days).saturating_mul(MS_PER_DAY);
        let cutoff = now_ms.saturating_sub(retention_ms);
        self.transcripts
            .purge_expired(guild_id, cutoff, limit)
            .await
    }

    async fn execute_auto_close(
        &self,
        ticket: &mut Ticket,
        cfg: &GuildConfig,
        guild_name: &str,
        close_reason: Option<&str>,
        audit_kind: &str,
        now_ms: i64,
    ) -> Result<(), AppError> {
        ticket.close(now_ms)?;
        let transcript = self
            .archive_and_send_transcript_with_cfg(
                ticket,
                cfg,
                guild_name,
                close_reason,
                cfg.audit_log_channel_id,
            )
            .await?;
        self.repo.update_ticket(ticket).await?;
        self.clear_warned_activity(ticket.id);

        if let Some(cid) = ticket.channel_id
            && let Err(err) = self
                .channel_port
                .set_channel_locked(
                    ticket.guild_id,
                    cid,
                    true,
                    close_reason.unwrap_or("Ticket auto-closed"),
                )
                .await
        {
            tracing::warn!(error = %err, %cid, "failed locking channel during auto-close");
        }

        self.record_audit(AuditEventParams {
            guild_id: ticket.guild_id,
            kind: audit_kind,
            actor_id: None,
            target_user_id: Some(ticket.author_id),
            channel_id: ticket.channel_id,
            summary: format!("Auto-closed ticket #{:04}", ticket.sequence_number),
            details_json: Some(
                serde_json::json!({
                    "ticket_id": ticket.id.get(),
                    "storage_key": transcript.storage_key,
                    "dm_delivered": transcript.dm_delivered,
                })
                .to_string(),
            ),
            now_ms,
        })
        .await;

        Ok(())
    }

    async fn archive_and_send_transcript_with_cfg(
        &self,
        ticket: &Ticket,
        cfg: &GuildConfig,
        guild_name: &str,
        close_reason: Option<&str>,
        deliver_channel_id: Option<ChannelId>,
    ) -> Result<TranscriptArchiveResult, AppError> {
        let messages = if let Some(cid) = ticket.channel_id {
            match self
                .channel_port
                .fetch_recent_messages(cid, MAX_TRANSCRIPT_FETCH_LIMIT)
                .await
            {
                Ok(mut msgs) => {
                    msgs.sort_by_key(|m| (m.created_at_epoch_ms, m.id.get()));
                    msgs
                }
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        %cid,
                        ticket_id = %ticket.id,
                        "failed fetching messages for transcript; archiving metadata snapshot"
                    );
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };

        let html = render_transcript_html(ticket, guild_name, &messages, close_reason);
        let compressed_bytes = compress_html_gzip(&html)?;
        let storage_key = self
            .transcripts
            .save_compressed_html(ticket.guild_id, ticket.id, &compressed_bytes)
            .await?;

        let filename = format!("ticket-{:04}-transcript.html.gz", ticket.sequence_number);
        let mut args = FluentArgs::new();
        args.set("ticket", format!("{:04}", ticket.sequence_number));
        args.set("guild", guild_name);
        let summary = tr(
            &self.translator,
            cfg.locale,
            "ticket-transcript-dm",
            Some(&args),
            &format!(
                "Compressed transcript archive attached for ticket #{:04} in **{guild_name}**.",
                ticket.sequence_number
            ),
        );

        let mut dm_delivered = false;
        let mut channel_delivered = false;

        if let Some(delivery) = &self.card_delivery {
            match delivery
                .send_dm_v2_file(
                    ticket.author_id,
                    &summary,
                    &filename,
                    compressed_bytes.clone(),
                )
                .await
            {
                Ok(()) => dm_delivered = true,
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        user_id = %ticket.author_id,
                        ticket_id = %ticket.id,
                        "could not DM transcript (DMs may be closed); continuing safely"
                    );
                }
            }

            if let Some(target_cid) = deliver_channel_id {
                match delivery
                    .send_v2_file(target_cid, &summary, &filename, compressed_bytes.clone())
                    .await
                {
                    Ok(_) => channel_delivered = true,
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            %target_cid,
                            ticket_id = %ticket.id,
                            "could not post transcript to channel"
                        );
                    }
                }
            }
        }

        Ok(TranscriptArchiveResult {
            storage_key,
            filename,
            compressed_bytes,
            message_count: messages.len(),
            dm_delivered,
            channel_delivered,
        })
    }

    fn already_warned_for(&self, ticket: &Ticket) -> bool {
        self.warned_activity
            .lock()
            .is_ok_and(|map| map.get(&ticket.id) == Some(&ticket.last_activity_epoch_ms))
    }

    fn mark_warned_activity(&self, ticket: &Ticket) {
        if let Ok(mut map) = self.warned_activity.lock() {
            map.insert(ticket.id, ticket.last_activity_epoch_ms);
        }
    }

    fn clear_warned_activity(&self, ticket_id: TicketId) {
        if let Ok(mut map) = self.warned_activity.lock() {
            map.remove(&ticket_id);
        }
    }

    async fn record_audit(&self, params: AuditEventParams<'_>) {
        let Some(repo) = &self.audit_repo else {
            return;
        };
        let entry = AuditLogEntry {
            id: next_record_id(params.now_ms),
            guild_id: params.guild_id,
            kind: params.kind.to_owned(),
            actor_id: params.actor_id,
            target_user_id: params.target_user_id,
            channel_id: params.channel_id,
            summary: params.summary,
            details_json: params.details_json,
            created_at_epoch_ms: params.now_ms,
        };
        if let Err(err) = repo.record_audit_log(&entry).await {
            tracing::warn!(error = %err, kind = params.kind, "failed recording ticket audit entry");
        }
    }
}

fn authorize_manage(actor: &ActorAuthority, cfg: &GuildConfig) -> Result<(), AppError> {
    authorize_permission(
        actor,
        PermissionKey::TicketsManage,
        cfg.moderator_role_id,
        &cfg.permission_roles,
    )?;
    Ok(())
}

fn collect_staff_role_ids(cfg: &GuildConfig) -> Vec<RoleId> {
    let mut seen = BTreeSet::new();
    let mut roles = Vec::new();
    if let Some(explicit) = cfg.permission_roles.get(&PermissionKey::TicketsManage) {
        for role_id in explicit {
            if seen.insert(*role_id) {
                roles.push(*role_id);
            }
        }
    }
    if let Some(mod_role) = cfg.moderator_role_id
        && seen.insert(mod_role)
    {
        roles.push(mod_role);
    }
    roles
}

fn normalize_optional_text(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn resolve_category_match(categories: &[TicketCategory], query: &str) -> Option<TicketCategory> {
    let trimmed = query.trim();
    if let Ok(cid) = trimmed.parse::<CategoryId>()
        && let Some(found) = categories.iter().find(|c| c.id == cid)
    {
        return Some(found.clone());
    }
    let needle = trimmed.to_lowercase();
    categories
        .iter()
        .find(|c| c.name.trim().to_lowercase() == needle)
        .cloned()
}

/// Formats a Discord-safe ticket channel slug `{cat-slug}-{seq:04}` (lowercase ASCII, max 100 chars).
#[must_use]
pub fn sanitize_ticket_channel_name(category_name: &str, sequence_number: u64) -> String {
    let mut slug = String::with_capacity(category_name.len().min(80));
    let mut prev_dash = true;
    for ch in category_name.chars() {
        if slug.len() >= 80 {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        slug.push_str("ticket");
    }
    format!("{slug}-{sequence_number:04}")
}

fn tr(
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

/// Escapes special HTML characters (`&`, `<`, `>`, `"`, `'`) to prevent XSS inside
/// self-contained HTML transcripts.
#[must_use]
pub fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

fn is_safe_http_url(url: &str) -> bool {
    let trimmed = url.trim();
    trimmed.starts_with("https://") || trimmed.starts_with("http://")
}

/// Renders a self-contained dark-theme HTML transcript with zero external CSS/JS dependencies.
#[must_use]
pub fn render_transcript_html(
    ticket: &Ticket,
    guild_name: &str,
    messages: &[ArchivedMessage],
    close_reason: Option<&str>,
) -> String {
    let esc_guild = html_escape(guild_name);
    let mut html = String::with_capacity(4096);
    append_transcript_head(&mut html, ticket, &esc_guild);
    append_transcript_header(&mut html, ticket, &esc_guild, close_reason);
    html.push_str("<main>");
    if messages.is_empty() {
        html.push_str(
            "<div class=\"empty\">No channel messages were recorded in this archive.</div>",
        );
    } else {
        for msg in messages {
            append_transcript_message(&mut html, msg);
        }
    }
    html.push_str("</main></div></body></html>");
    html
}

fn append_transcript_head(html: &mut String, ticket: &Ticket, esc_guild: &str) {
    let _ = writeln!(
        html,
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>Ticket #{:04} · {esc_guild}</title>\
         <style>\
         :root{{--bg:#0b0914;--card:#161124;--border:#2b2144;--accent:#9B5DE5;--orchid:#A855F7;--text:#f1f5f9;--muted:#94a3b8;}}\
         *{{box-sizing:border-box;}}body{{margin:0;padding:24px;background:var(--bg);color:var(--text);font-family:system-ui,-apple-system,Segoe UI,Roboto,sans-serif;line-height:1.5;}}\
         .wrap{{max-width:920px;margin:0 auto;}}\
         .header{{background:var(--card);border:1px solid var(--border);border-left:4px solid var(--accent);border-radius:12px;padding:20px;margin-bottom:20px;}}\
         .header h1{{margin:0 0 8px;font-size:1.35rem;color:#fff;}}\
         .meta{{display:flex;flex-wrap:wrap;gap:12px 20px;font-size:0.88rem;color:var(--muted);}}\
         .badge{{display:inline-block;padding:2px 8px;border-radius:999px;background:rgba(155,93,229,0.2);color:#d8b4fe;font-weight:600;font-size:0.78rem;}}\
         .msg{{background:var(--card);border:1px solid var(--border);border-radius:10px;padding:14px 16px;margin-bottom:10px;}}\
         .msg-head{{display:flex;align-items:center;gap:8px;margin-bottom:6px;font-size:0.88rem;}}\
         .author{{font-weight:600;color:#e9d5ff;}}\
         .time{{color:var(--muted);font-size:0.8rem;margin-left:auto;}}\
         .content{{white-space:pre-wrap;word-break:break-word;font-size:0.95rem;}}\
         .atts{{margin-top:8px;display:flex;flex-wrap:wrap;gap:8px;}}\
         .att{{display:inline-block;padding:4px 10px;border-radius:6px;background:#221a38;border:1px solid var(--border);color:#c4b5fd;text-decoration:none;font-size:0.82rem;}}\
         .empty{{color:var(--muted);text-align:center;padding:32px;background:var(--card);border-radius:10px;border:1px dashed var(--border);}}\
         </style></head><body><div class=\"wrap\">",
        ticket.sequence_number
    );
}

fn append_transcript_header(
    html: &mut String,
    ticket: &Ticket,
    esc_guild: &str,
    close_reason: Option<&str>,
) {
    let esc_subject = html_escape(&ticket.subject);
    let status_label = match ticket.status {
        TicketStatus::Open => "Open",
        TicketStatus::Claimed => "Claimed",
        TicketStatus::Closed => "Closed",
    };
    let opened_str = format_utc_timestamp(ticket.opened_at_epoch_ms);
    let closed_str = ticket
        .closed_at_epoch_ms
        .map_or_else(|| "Active".to_owned(), format_utc_timestamp);
    let _ = writeln!(
        html,
        "<header class=\"header\">\
         <h1>Ticket #{:04} — {esc_subject}</h1>\
         <div class=\"meta\">\
         <span>Server: <strong>{esc_guild}</strong></span>\
         <span>Status: <span class=\"badge\">{status_label}</span></span>\
         <span>Author ID: <code>{}</code></span>\
         <span>Opened: {opened_str}</span>\
         <span>Closed: {closed_str}</span>",
        ticket.sequence_number,
        ticket.author_id.get(),
    );
    if let Some(reason) = close_reason.map(str::trim).filter(|s| !s.is_empty()) {
        let _ = write!(
            html,
            "<span>Reason: <strong>{}</strong></span>",
            html_escape(reason)
        );
    }
    html.push_str("</div></header>");
}

fn append_transcript_message(html: &mut String, msg: &ArchivedMessage) {
    let author = html_escape(&msg.author_name);
    let ts = format_utc_timestamp(msg.created_at_epoch_ms);
    let body = html_escape(&msg.content);
    let bot_badge = if msg.author_is_bot {
        "<span class=\"badge\">BOT</span>"
    } else {
        ""
    };
    let _ = write!(
        html,
        "<article class=\"msg\">\
         <div class=\"msg-head\">\
         <span class=\"author\">{author}</span>{bot_badge}\
         <span class=\"time\">{ts}</span>\
         </div>\
         <div class=\"content\">{body}</div>"
    );
    if !msg.attachments.is_empty() {
        html.push_str("<div class=\"atts\">");
        for att in &msg.attachments {
            let esc_name = html_escape(&att.filename);
            if is_safe_http_url(&att.url) {
                let esc_url = html_escape(&att.url);
                let _ = write!(
                    html,
                    "<a class=\"att\" href=\"{esc_url}\" rel=\"noopener noreferrer\">{esc_name} ({} B)</a>",
                    att.size_bytes
                );
            } else {
                let _ = write!(
                    html,
                    "<span class=\"att\">{esc_name} ({} B)</span>",
                    att.size_bytes
                );
            }
        }
        html.push_str("</div>");
    }
    html.push_str("</article>");
}

/// Gzip-compresses `html` bytes for storage and attachment delivery.
///
/// # Errors
///
/// Returns [`AppError::Storage`] if compression fails.
pub fn compress_html_gzip(html: &str) -> Result<Vec<u8>, AppError> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(html.as_bytes())
        .map_err(|err| AppError::Storage(format!("transcript gzip write failed: {err}")))?;
    encoder
        .finish()
        .map_err(|err| AppError::Storage(format!("transcript gzip finish failed: {err}")))
}

/// Decompresses gzip-compressed HTML transcript bytes back into UTF-8 HTML,
/// enforcing [`MAX_DECOMPRESSED_HTML_BYTES`] against gzip bombs.
///
/// # Errors
///
/// Returns [`AppError::Storage`] if decompression exceeds the cap or UTF-8 decoding fails.
pub fn decompress_html_gzip(bytes: &[u8]) -> Result<String, AppError> {
    let decoder = GzDecoder::new(bytes);
    let mut buf = Vec::new();
    decoder
        .take(MAX_DECOMPRESSED_HTML_BYTES.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|err| AppError::Storage(format!("transcript gzip read failed: {err}")))?;
    if u64::try_from(buf.len()).unwrap_or(u64::MAX) > MAX_DECOMPRESSED_HTML_BYTES {
        return Err(AppError::Storage(format!(
            "transcript gzip payload exceeds maximum decompressed size ({MAX_DECOMPRESSED_HTML_BYTES} bytes)"
        )));
    }
    String::from_utf8(buf)
        .map_err(|err| AppError::Storage(format!("transcript UTF-8 decode failed: {err}")))
}

fn format_utc_timestamp(epoch_ms: i64) -> String {
    let total_secs = epoch_ms.div_euclid(1_000);
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    // Civil calendar conversion from Unix epoch days (Howard Hinnant algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + i64::from(m <= 2);

    format!("{year:04}-{m:02}-{d:02} {hour:02}:{minute:02}:{second:02} UTC")
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashSet};
    use std::future::Future;
    use std::pin::pin;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::task::{Context, Poll, Waker};

    use flate2::read::GzDecoder;
    use nebulosa_domain::{CustomFieldStyle, MAX_NOTES_PER_TICKET, MessageId};

    use super::*;
    use crate::{ArchivedAttachment, BoxFuture, GuildConfigRepo, NebulosaCaches};

    fn block_on<F: Future>(fut: F) -> F::Output {
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        let mut pinned = pin!(fut);
        loop {
            match pinned.as_mut().poll(&mut cx) {
                Poll::Ready(out) => return out,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }

    struct TestClock {
        now: Mutex<i64>,
    }

    impl TestClock {
        fn new(initial: i64) -> Self {
            Self {
                now: Mutex::new(initial),
            }
        }

        fn advance_ms(&self, delta: i64) {
            if let Ok(mut guard) = self.now.lock() {
                *guard += delta;
            }
        }
    }

    impl ClockPort for TestClock {
        fn now_epoch_ms(&self) -> i64 {
            self.now.lock().map_or(0, |g| *g)
        }
    }

    #[derive(Default)]
    struct MockGuildRepo(Mutex<HashMap<GuildId, GuildConfig>>);

    impl GuildConfigRepo for MockGuildRepo {
        fn get_guild_config(
            &self,
            guild_id: GuildId,
        ) -> BoxFuture<'_, Result<Option<GuildConfig>, AppError>> {
            Box::pin(async move {
                let guard = self
                    .0
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                Ok(guard.get(&guild_id).cloned())
            })
        }

        fn upsert_guild_config<'a>(
            &'a self,
            config: &'a GuildConfig,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                let mut guard = self
                    .0
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                guard.insert(config.guild_id, config.clone());
                Ok(())
            })
        }
    }

    #[derive(Default)]
    struct MockTicketRepo {
        tickets: Mutex<BTreeMap<TicketId, Ticket>>,
        categories: Mutex<BTreeMap<CategoryId, TicketCategory>>,
        notes: Mutex<Vec<TicketNote>>,
        sequences: Mutex<HashMap<GuildId, u64>>,
        fail_create_ticket: AtomicBool,
    }

    impl TicketRepo for MockTicketRepo {
        fn create_ticket<'a>(&'a self, ticket: &'a Ticket) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                if self.fail_create_ticket.load(Ordering::SeqCst) {
                    return Err(AppError::Storage("simulated DB write error".to_owned()));
                }
                let mut guard = self
                    .tickets
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                guard.insert(ticket.id, ticket.clone());
                Ok(())
            })
        }

        fn get_ticket(
            &self,
            guild_id: GuildId,
            ticket_id: TicketId,
        ) -> BoxFuture<'_, Result<Option<Ticket>, AppError>> {
            Box::pin(async move {
                let guard = self
                    .tickets
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                Ok(guard
                    .get(&ticket_id)
                    .filter(|t| t.guild_id == guild_id)
                    .cloned())
            })
        }

        fn get_ticket_by_channel(
            &self,
            guild_id: GuildId,
            channel_id: ChannelId,
        ) -> BoxFuture<'_, Result<Option<Ticket>, AppError>> {
            Box::pin(async move {
                let guard = self
                    .tickets
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                Ok(guard
                    .values()
                    .rev()
                    .find(|t| t.guild_id == guild_id && t.channel_id == Some(channel_id))
                    .cloned())
            })
        }

        fn find_active_by_author_and_category(
            &self,
            guild_id: GuildId,
            author_id: UserId,
            category_id: CategoryId,
        ) -> BoxFuture<'_, Result<Option<Ticket>, AppError>> {
            Box::pin(async move {
                let guard = self
                    .tickets
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                Ok(guard
                    .values()
                    .find(|t| {
                        t.guild_id == guild_id
                            && t.author_id == author_id
                            && t.category_id == category_id
                            && t.status != TicketStatus::Closed
                    })
                    .cloned())
            })
        }

        fn next_sequence(&self, guild_id: GuildId) -> BoxFuture<'_, Result<u64, AppError>> {
            Box::pin(async move {
                let mut guard = self
                    .sequences
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                let next = guard.entry(guild_id).or_insert(0);
                *next += 1;
                Ok(*next)
            })
        }

        fn update_ticket<'a>(&'a self, ticket: &'a Ticket) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                let mut guard = self
                    .tickets
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                if !guard.contains_key(&ticket.id) {
                    return Err(AppError::Storage("ticket not found".to_owned()));
                }
                guard.insert(ticket.id, ticket.clone());
                Ok(())
            })
        }

        fn list_active_tickets(
            &self,
            guild_id: GuildId,
        ) -> BoxFuture<'_, Result<Vec<Ticket>, AppError>> {
            Box::pin(async move {
                let guard = self
                    .tickets
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                Ok(guard
                    .values()
                    .filter(|t| t.guild_id == guild_id && t.status != TicketStatus::Closed)
                    .cloned()
                    .collect())
            })
        }

        fn list_categories(
            &self,
            guild_id: GuildId,
        ) -> BoxFuture<'_, Result<Vec<TicketCategory>, AppError>> {
            Box::pin(async move {
                let guard = self
                    .categories
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                let mut out: Vec<_> = guard
                    .values()
                    .filter(|c| c.guild_id == guild_id)
                    .cloned()
                    .collect();
                out.sort_by_key(|c| (c.position, c.id));
                Ok(out)
            })
        }

        fn upsert_category<'a>(
            &'a self,
            category: &'a TicketCategory,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                let mut guard = self
                    .categories
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                guard.insert(category.id, category.clone());
                Ok(())
            })
        }

        fn delete_category(
            &self,
            guild_id: GuildId,
            category_id: CategoryId,
        ) -> BoxFuture<'_, Result<bool, AppError>> {
            Box::pin(async move {
                let mut guard = self
                    .categories
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                if guard
                    .get(&category_id)
                    .is_some_and(|c| c.guild_id == guild_id)
                {
                    guard.remove(&category_id);
                    Ok(true)
                } else {
                    Ok(false)
                }
            })
        }

        fn add_note<'a>(&'a self, note: &'a TicketNote) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                let mut guard = self
                    .notes
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                guard.push(note.clone());
                Ok(())
            })
        }

        fn list_notes(
            &self,
            guild_id: GuildId,
            ticket_id: TicketId,
        ) -> BoxFuture<'_, Result<Vec<TicketNote>, AppError>> {
            Box::pin(async move {
                let guard = self
                    .notes
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                Ok(guard
                    .iter()
                    .filter(|n| n.guild_id == guild_id && n.ticket_id == ticket_id)
                    .cloned()
                    .collect())
            })
        }

        fn delete_note(
            &self,
            guild_id: GuildId,
            ticket_id: TicketId,
            note_id: u64,
            actor_id: UserId,
        ) -> BoxFuture<'_, Result<bool, AppError>> {
            Box::pin(async move {
                let mut guard = self
                    .notes
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                let before = guard.len();
                guard.retain(|n| {
                    !(n.guild_id == guild_id
                        && n.ticket_id == ticket_id
                        && n.id == note_id
                        && n.author_id == actor_id)
                });
                Ok(guard.len() < before)
            })
        }
    }

    type StoredTranscriptRow = (GuildId, TicketId, String, Vec<u8>, i64);

    #[derive(Default)]
    struct MockTranscriptStore {
        items: Mutex<Vec<StoredTranscriptRow>>,
        clock: Mutex<i64>,
    }

    impl TranscriptStore for MockTranscriptStore {
        fn save_compressed_html<'a>(
            &'a self,
            guild_id: GuildId,
            ticket_id: TicketId,
            html_gzip: &'a [u8],
        ) -> BoxFuture<'a, Result<String, AppError>> {
            Box::pin(async move {
                let mut guard = self
                    .items
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                let key = format!(
                    "transcripts/{}/{}/{}",
                    guild_id.get(),
                    ticket_id.get(),
                    guard.len() + 1
                );
                let ts = self.clock.lock().map_or(1_000, |g| *g);
                guard.push((guild_id, ticket_id, key.clone(), html_gzip.to_vec(), ts));
                Ok(key)
            })
        }

        fn load_compressed_html<'a>(
            &'a self,
            guild_id: GuildId,
            storage_key: &'a str,
        ) -> BoxFuture<'a, Result<Option<Vec<u8>>, AppError>> {
            Box::pin(async move {
                let guard = self
                    .items
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                Ok(guard
                    .iter()
                    .find(|(g, _, k, _, _)| *g == guild_id && k == storage_key)
                    .map(|(_, _, _, b, _)| b.clone()))
            })
        }

        fn purge_expired(
            &self,
            guild_id: GuildId,
            cutoff_epoch_ms: i64,
            limit: u32,
        ) -> BoxFuture<'_, Result<u64, AppError>> {
            Box::pin(async move {
                let mut guard = self
                    .items
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                let mut removed = 0_u64;
                let max_remove = u64::from(limit);
                guard.retain(|(g, _, _, _, ts)| {
                    if *g == guild_id && *ts < cutoff_epoch_ms && removed < max_remove {
                        removed += 1;
                        false
                    } else {
                        true
                    }
                });
                Ok(removed)
            })
        }
    }

    struct MockChannelPort {
        next_channel: AtomicU64,
        live_channels: Mutex<HashSet<ChannelId>>,
        deleted_channels: Mutex<Vec<ChannelId>>,
        locked_channels: Mutex<Vec<(ChannelId, bool)>>,
        renamed_channels: Mutex<Vec<(ChannelId, String, String)>>,
        rename_should_fail: std::sync::atomic::AtomicBool,
        messages: Mutex<HashMap<ChannelId, Vec<ArchivedMessage>>>,
    }

    impl Default for MockChannelPort {
        fn default() -> Self {
            Self {
                next_channel: AtomicU64::new(5_000),
                live_channels: Mutex::new(HashSet::new()),
                deleted_channels: Mutex::new(Vec::new()),
                locked_channels: Mutex::new(Vec::new()),
                renamed_channels: Mutex::new(Vec::new()),
                rename_should_fail: std::sync::atomic::AtomicBool::new(false),
                messages: Mutex::new(HashMap::new()),
            }
        }
    }

    impl TicketChannelPort for MockChannelPort {
        fn set_channel_locked<'a>(
            &'a self,
            _guild_id: GuildId,
            channel_id: ChannelId,
            locked: bool,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                let mut guard = self
                    .locked_channels
                    .lock()
                    .map_err(|e| AppError::Discord(e.to_string()))?;
                guard.push((channel_id, locked));
                Ok(())
            })
        }

        fn create_ticket_channel<'a>(
            &'a self,
            _params: CreateTicketChannelParams<'a>,
        ) -> BoxFuture<'a, Result<ChannelId, AppError>> {
            Box::pin(async move {
                let id = ChannelId::new(self.next_channel.fetch_add(1, Ordering::SeqCst))?;
                let mut live = self
                    .live_channels
                    .lock()
                    .map_err(|e| AppError::Discord(e.to_string()))?;
                live.insert(id);
                Ok(id)
            })
        }

        fn delete_channel<'a>(
            &'a self,
            channel_id: ChannelId,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                if let Ok(mut live) = self.live_channels.lock() {
                    live.remove(&channel_id);
                }
                if let Ok(mut deleted) = self.deleted_channels.lock() {
                    deleted.push(channel_id);
                }
                Ok(())
            })
        }

        fn rename_channel<'a>(
            &'a self,
            channel_id: ChannelId,
            new_name: &'a str,
            reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                if self.rename_should_fail.load(Ordering::SeqCst) {
                    return Err(AppError::Discord("429 rate limited".to_owned()));
                }
                if let Ok(mut renamed) = self.renamed_channels.lock() {
                    renamed.push((channel_id, new_name.to_owned(), reason.to_owned()));
                }
                Ok(())
            })
        }

        fn channel_exists(&self, channel_id: ChannelId) -> BoxFuture<'_, Result<bool, AppError>> {
            Box::pin(async move {
                let live = self
                    .live_channels
                    .lock()
                    .map_err(|e| AppError::Discord(e.to_string()))?;
                Ok(live.contains(&channel_id))
            })
        }

        fn fetch_recent_messages(
            &self,
            channel_id: ChannelId,
            _limit: u16,
        ) -> BoxFuture<'_, Result<Vec<ArchivedMessage>, AppError>> {
            Box::pin(async move {
                let guard = self
                    .messages
                    .lock()
                    .map_err(|e| AppError::Discord(e.to_string()))?;
                Ok(guard.get(&channel_id).cloned().unwrap_or_default())
            })
        }
    }

    #[derive(Default)]
    struct MockDeliveryAndGateway {
        dm_fail: AtomicBool,
        dm_files: Mutex<Vec<(UserId, String, Vec<u8>)>>,
        channel_msgs: Mutex<Vec<(ChannelId, String)>>,
    }

    impl CardDeliveryPort for MockDeliveryAndGateway {
        fn send_rendered_card<'a>(
            &'a self,
            _channel_id: ChannelId,
            _title: Option<&'a str>,
            _body: &'a str,
            _card: &'a crate::RenderedCard,
            _description: Option<&'a str>,
        ) -> BoxFuture<'a, Result<MessageId, AppError>> {
            Box::pin(async move { Ok(MessageId::new(1)?) })
        }

        fn send_v2_file<'a>(
            &'a self,
            _channel_id: ChannelId,
            _summary_markdown: &'a str,
            _filename: &'a str,
            _bytes: Vec<u8>,
        ) -> BoxFuture<'a, Result<MessageId, AppError>> {
            Box::pin(async move { Ok(MessageId::new(2)?) })
        }

        fn send_dm_v2_file<'a>(
            &'a self,
            user_id: UserId,
            _summary_markdown: &'a str,
            filename: &'a str,
            bytes: Vec<u8>,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                if self.dm_fail.load(Ordering::SeqCst) {
                    return Err(AppError::Discord(
                        "Cannot send messages to this user".to_owned(),
                    ));
                }
                let mut guard = self
                    .dm_files
                    .lock()
                    .map_err(|e| AppError::Discord(e.to_string()))?;
                guard.push((user_id, filename.to_owned(), bytes));
                Ok(())
            })
        }
    }

    impl DiscordGatewayPort for MockDeliveryAndGateway {
        fn send_channel_message<'a>(
            &'a self,
            _guild_id: GuildId,
            channel_id: ChannelId,
            text: &'a str,
        ) -> BoxFuture<'a, Result<MessageId, AppError>> {
            Box::pin(async move {
                let mut guard = self
                    .channel_msgs
                    .lock()
                    .map_err(|e| AppError::Discord(e.to_string()))?;
                guard.push((channel_id, text.to_owned()));
                Ok(MessageId::new(99)?)
            })
        }

        fn send_direct_message<'a>(
            &'a self,
            _user_id: UserId,
            _text: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move { Ok(()) })
        }

        fn apply_timeout<'a>(
            &'a self,
            _guild_id: GuildId,
            _user_id: UserId,
            _duration_secs: u64,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move { Ok(()) })
        }

        fn remove_timeout<'a>(
            &'a self,
            _guild_id: GuildId,
            _user_id: UserId,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move { Ok(()) })
        }

        fn kick_member<'a>(
            &'a self,
            _guild_id: GuildId,
            _user_id: UserId,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move { Ok(()) })
        }

        fn ban_member<'a>(
            &'a self,
            _guild_id: GuildId,
            _user_id: UserId,
            _delete_message_seconds: u32,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move { Ok(()) })
        }

        fn unban_member<'a>(
            &'a self,
            _guild_id: GuildId,
            _user_id: UserId,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move { Ok(()) })
        }

        fn sync_member_roles<'a>(
            &'a self,
            _guild_id: GuildId,
            _user_id: UserId,
            _add_roles: &'a [RoleId],
            _remove_roles: &'a [RoleId],
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move { Ok(()) })
        }
    }

    fn make_actor(
        uid: u64,
        role_ids: Vec<RoleId>,
        admin: bool,
    ) -> Result<ActorAuthority, DomainError> {
        Ok(ActorAuthority {
            user_id: UserId::new(uid)?,
            is_guild_owner: false,
            is_administrator: admin,
            has_manage_guild: false,
            highest_role_position: 10,
            role_ids,
        })
    }

    struct Harness {
        service: TicketService,
        ticket_repo: Arc<MockTicketRepo>,
        transcripts: Arc<MockTranscriptStore>,
        channel_port: Arc<MockChannelPort>,
        delivery_gw: Arc<MockDeliveryAndGateway>,
        clock: Arc<TestClock>,
        guild_id: GuildId,
        staff_role: RoleId,
    }

    fn setup_harness() -> Result<Harness, Box<dyn std::error::Error>> {
        let guild_id = GuildId::new(100)?;
        let staff_role = RoleId::new(700)?;
        let guild_repo = Arc::new(MockGuildRepo::default());
        let mut cfg = GuildConfig::new(guild_id);
        cfg.locale = Locale::En;
        cfg.permission_roles
            .insert(PermissionKey::TicketsManage, vec![staff_role]);
        block_on(guild_repo.upsert_guild_config(&cfg))?;

        let caches = NebulosaCaches::new(16, 16);
        let guild_configs = Arc::new(GuildConfigService::new(guild_repo, caches));
        let ticket_repo = Arc::new(MockTicketRepo::default());
        let transcripts = Arc::new(MockTranscriptStore::default());
        let channel_port = Arc::new(MockChannelPort::default());
        let delivery_gw = Arc::new(MockDeliveryAndGateway::default());
        let translator = Arc::new(Translator::new()?);
        let clock = Arc::new(TestClock::new(10_000_000));

        let service = TicketService::new(
            guild_configs,
            ticket_repo.clone(),
            transcripts.clone(),
            channel_port.clone(),
            translator,
            clock.clone(),
        )
        .with_card_delivery(delivery_gw.clone())
        .with_gateway(delivery_gw.clone());

        Ok(Harness {
            service,
            ticket_repo,
            transcripts,
            channel_port,
            delivery_gw,
            clock,
            guild_id,
            staff_role,
        })
    }

    fn sample_custom_fields() -> Result<Vec<CustomFieldDef>, DomainError> {
        Ok(vec![
            CustomFieldDef::new(
                "env",
                "Environment",
                None,
                true,
                1,
                50,
                CustomFieldStyle::Short,
            )?,
            CustomFieldDef::new(
                "ver",
                "Version",
                None,
                false,
                0,
                20,
                CustomFieldStyle::Short,
            )?,
            CustomFieldDef::new(
                "err",
                "Logs",
                None,
                false,
                0,
                400,
                CustomFieldStyle::Paragraph,
            )?,
        ])
    }

    #[test]
    fn category_rollback_and_duplicate_open_work() -> Result<(), Box<dyn std::error::Error>> {
        let h = setup_harness()?;
        let admin = make_actor(1, vec![], true)?;
        let member = make_actor(4, vec![], false)?;

        block_on(async {
            let fields = sample_custom_fields()?;
            let cat = h
                .service
                .upsert_category(
                    h.guild_id,
                    &admin,
                    UpsertCategoryInput {
                        category_id: None,
                        name: "Billing".to_owned(),
                        emoji: Some("💳".to_owned()),
                        description: Some("Payment issues".to_owned()),
                        position: 1,
                        custom_fields: fields,
                    },
                )
                .await?;
            assert_eq!(h.service.list_categories(h.guild_id).await?.len(), 1);

            h.ticket_repo
                .fail_create_ticket
                .store(true, Ordering::SeqCst);
            assert!(
                h.service
                    .open_root_ticket(OpenRootTicketParams {
                        guild_id: h.guild_id,
                        author_id: member.user_id,
                        category_id: cat.id,
                        subject: "Rollback test".to_owned(),
                        description: None,
                        custom_answers: Vec::new(),
                        parent_discord_category_id: None,
                    })
                    .await
                    .is_err()
            );
            assert_eq!(
                h.channel_port
                    .deleted_channels
                    .lock()
                    .map_or(0, |d| d.len()),
                1
            );
            h.ticket_repo
                .fail_create_ticket
                .store(false, Ordering::SeqCst);

            let _opened = h
                .service
                .open_root_ticket(OpenRootTicketParams {
                    guild_id: h.guild_id,
                    author_id: member.user_id,
                    category_id: cat.id,
                    subject: "Invoice help".to_owned(),
                    description: Some("Need receipt".to_owned()),
                    custom_answers: vec![("Environment".to_owned(), "Prod".to_owned())],
                    parent_discord_category_id: None,
                })
                .await?;

            let dup = h
                .service
                .open_root_ticket(OpenRootTicketParams {
                    guild_id: h.guild_id,
                    author_id: member.user_id,
                    category_id: cat.id,
                    subject: "Second one".to_owned(),
                    description: None,
                    custom_answers: Vec::new(),
                    parent_discord_category_id: None,
                })
                .await;
            assert!(matches!(
                dup,
                Err(AppError::Domain(DomainError::Validation(ref msg)))
                    if parse_duplicate_active_message(msg).is_some()
            ));
            Ok::<_, Box<dyn std::error::Error>>(())
        })?;
        Ok(())
    }

    #[test]
    fn subtickets_depth_inheritance_and_staff_transitions_work()
    -> Result<(), Box<dyn std::error::Error>> {
        let h = setup_harness()?;
        let admin = make_actor(1, vec![], true)?;
        let staff = make_actor(2, vec![h.staff_role], false)?;
        let other_staff = make_actor(3, vec![h.staff_role], false)?;
        let member = make_actor(4, vec![], false)?;

        block_on(async {
            let cat = h
                .service
                .upsert_category(
                    h.guild_id,
                    &admin,
                    UpsertCategoryInput {
                        category_id: None,
                        name: "Billing".to_owned(),
                        emoji: None,
                        description: None,
                        position: 0,
                        custom_fields: Vec::new(),
                    },
                )
                .await?;
            let opened = h
                .service
                .open_root_ticket(OpenRootTicketParams {
                    guild_id: h.guild_id,
                    author_id: member.user_id,
                    category_id: cat.id,
                    subject: "Parent".to_owned(),
                    description: None,
                    custom_answers: Vec::new(),
                    parent_discord_category_id: None,
                })
                .await?;

            let sub1 = h
                .service
                .open_subticket(OpenSubticketParams {
                    guild_id: h.guild_id,
                    actor: &staff,
                    parent_ticket_id: opened.ticket.id,
                    subject: "Sub 1".to_owned(),
                    description: None,
                    parent_discord_category_id: None,
                })
                .await?;
            assert_eq!(sub1.ticket.category_id, cat.id);
            assert_eq!(sub1.ticket.depth, 1);

            let sub2 = h
                .service
                .open_subticket(OpenSubticketParams {
                    guild_id: h.guild_id,
                    actor: &staff,
                    parent_ticket_id: sub1.ticket.id,
                    subject: "Sub 2".to_owned(),
                    description: None,
                    parent_discord_category_id: None,
                })
                .await?;
            assert_eq!(sub2.ticket.depth, 2);

            assert!(
                h.service
                    .open_subticket(OpenSubticketParams {
                        guild_id: h.guild_id,
                        actor: &staff,
                        parent_ticket_id: sub2.ticket.id,
                        subject: "Sub 3".to_owned(),
                        description: None,
                        parent_discord_category_id: None,
                    })
                    .await
                    .is_err()
            );

            assert!(
                h.service
                    .claim(h.guild_id, opened.ticket.id, &member)
                    .await
                    .is_err()
            );
            let claimed = h
                .service
                .claim(h.guild_id, opened.ticket.id, &staff)
                .await?;
            assert_eq!(claimed.status, TicketStatus::Claimed);
            let transferred = h
                .service
                .transfer(h.guild_id, opened.ticket.id, &staff, other_staff.user_id)
                .await?;
            assert_eq!(transferred.claimed_by, Some(other_staff.user_id));

            let unclaimed = h
                .service
                .unclaim(h.guild_id, opened.ticket.id, &other_staff)
                .await?;
            assert_eq!(unclaimed.status, TicketStatus::Open);
            Ok::<_, Box<dyn std::error::Error>>(())
        })?;
        Ok(())
    }

    #[test]
    fn transcript_html_xss_and_dm_closed_close_reopen_work()
    -> Result<(), Box<dyn std::error::Error>> {
        let h = setup_harness()?;
        let admin = make_actor(1, vec![], true)?;
        let staff = make_actor(2, vec![h.staff_role], false)?;
        let member = make_actor(4, vec![], false)?;

        block_on(async {
            let cat = h
                .service
                .upsert_category(
                    h.guild_id,
                    &admin,
                    UpsertCategoryInput {
                        category_id: None,
                        name: "Transcripts".to_owned(),
                        emoji: None,
                        description: None,
                        position: 0,
                        custom_fields: Vec::new(),
                    },
                )
                .await?;
            let opened = h
                .service
                .open_root_ticket(OpenRootTicketParams {
                    guild_id: h.guild_id,
                    author_id: member.user_id,
                    category_id: cat.id,
                    subject: "Invoice <script>alert(1)</script>".to_owned(),
                    description: None,
                    custom_answers: Vec::new(),
                    parent_discord_category_id: None,
                })
                .await?;

            if let Ok(mut msgs) = h.channel_port.messages.lock() {
                msgs.insert(
                    opened.channel_id,
                    vec![ArchivedMessage {
                        id: MessageId::new(1)?,
                        author_id: member.user_id,
                        author_name: "Tester".to_owned(),
                        author_is_bot: false,
                        content: "Hello <img onerror=alert(1)>".to_owned(),
                        created_at_epoch_ms: 10_000_000,
                        attachments: vec![ArchivedAttachment {
                            filename: "log.txt".to_owned(),
                            url: "https://cdn.example.com/log.txt".to_owned(),
                            size_bytes: 42,
                        }],
                    }],
                );
            }
            h.delivery_gw.dm_fail.store(true, Ordering::SeqCst);
            let closed = h
                .service
                .close(
                    h.guild_id,
                    opened.ticket.id,
                    &member,
                    "Nebula",
                    Some("Resolved"),
                    false,
                )
                .await?;
            assert_eq!(closed.ticket.status, TicketStatus::Closed);
            assert!(!closed.transcript.dm_delivered);

            let stored = h
                .transcripts
                .load_compressed_html(h.guild_id, &closed.transcript.storage_key)
                .await?
                .ok_or("missing stored transcript")?;
            let mut decoder = GzDecoder::new(stored.as_slice());
            let mut html = String::new();
            decoder.read_to_string(&mut html)?;
            assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
            assert!(html.contains("https://cdn.example.com/log.txt"));
            assert!(!html.contains("<script>"));

            assert!(
                h.service
                    .open_subticket(OpenSubticketParams {
                        guild_id: h.guild_id,
                        actor: &staff,
                        parent_ticket_id: opened.ticket.id,
                        subject: "Late sub".to_owned(),
                        description: None,
                        parent_discord_category_id: None,
                    })
                    .await
                    .is_err()
            );
            let reopened = h
                .service
                .reopen(h.guild_id, opened.ticket.id, &staff)
                .await?;
            assert_eq!(reopened.status, TicketStatus::Open);
            Ok::<_, Box<dyn std::error::Error>>(())
        })?;
        Ok(())
    }

    #[test]
    fn notes_cap_and_author_only_delete_work() -> Result<(), Box<dyn std::error::Error>> {
        let h = setup_harness()?;
        let admin = make_actor(1, vec![], true)?;
        let staff = make_actor(2, vec![h.staff_role], false)?;
        let other_staff = make_actor(3, vec![h.staff_role], false)?;
        let member = make_actor(4, vec![], false)?;

        block_on(async {
            let cat = h
                .service
                .upsert_category(
                    h.guild_id,
                    &admin,
                    UpsertCategoryInput {
                        category_id: None,
                        name: "Notes".to_owned(),
                        emoji: None,
                        description: None,
                        position: 0,
                        custom_fields: Vec::new(),
                    },
                )
                .await?;
            let opened = h
                .service
                .open_root_ticket(OpenRootTicketParams {
                    guild_id: h.guild_id,
                    author_id: member.user_id,
                    category_id: cat.id,
                    subject: "Note limits".to_owned(),
                    description: None,
                    custom_answers: Vec::new(),
                    parent_discord_category_id: None,
                })
                .await?;

            let note = h
                .service
                .add_note(h.guild_id, opened.ticket.id, &staff, "Internal note")
                .await?;
            assert!(
                !h.service
                    .delete_note(h.guild_id, opened.ticket.id, note.id, &other_staff)
                    .await?
            );
            assert!(
                h.service
                    .delete_note(h.guild_id, opened.ticket.id, note.id, &staff)
                    .await?
            );
            for i in 0..MAX_NOTES_PER_TICKET {
                h.service
                    .add_note(h.guild_id, opened.ticket.id, &staff, &format!("Note {i}"))
                    .await?;
            }
            assert!(
                h.service
                    .add_note(h.guild_id, opened.ticket.id, &staff, "Overflow")
                    .await
                    .is_err()
            );
            Ok::<_, Box<dyn std::error::Error>>(())
        })?;
        Ok(())
    }

    #[test]
    fn inactivity_warn_dedup_timers_reconcile_and_retention_work()
    -> Result<(), Box<dyn std::error::Error>> {
        let h = setup_harness()?;
        let admin = make_actor(1, vec![], true)?;
        let staff = make_actor(2, vec![h.staff_role], false)?;
        let member = make_actor(4, vec![], false)?;

        block_on(async {
            let cat = h
                .service
                .upsert_category(
                    h.guild_id,
                    &admin,
                    UpsertCategoryInput {
                        category_id: None,
                        name: "Support".to_owned(),
                        emoji: None,
                        description: None,
                        position: 0,
                        custom_fields: Vec::new(),
                    },
                )
                .await?;
            let t1 = h
                .service
                .open_root_ticket(OpenRootTicketParams {
                    guild_id: h.guild_id,
                    author_id: member.user_id,
                    category_id: cat.id,
                    subject: "Inactivity test".to_owned(),
                    description: None,
                    custom_answers: Vec::new(),
                    parent_discord_category_id: None,
                })
                .await?;

            // Advance 36h -> warns exactly once.
            h.clock.advance_ms(36 * 3_600 * 1_000);
            let s1 = h
                .service
                .sweep_inactivity_and_timers(h.guild_id, "Nebula", h.clock.now_epoch_ms())
                .await?;
            assert_eq!(s1.inactivity_warned, 1);
            let s2 = h
                .service
                .sweep_inactivity_and_timers(h.guild_id, "Nebula", h.clock.now_epoch_ms())
                .await?;
            assert_eq!(s2.inactivity_warned, 0);

            // New activity resets inactivity & warning latch; timer overrides and closes when due.
            h.clock.advance_ms(1_000);
            h.service
                .touch_activity(h.guild_id, t1.channel_id, h.clock.now_epoch_ms())
                .await?;
            h.service
                .schedule_close(
                    h.guild_id,
                    t1.ticket.id,
                    &staff,
                    60,
                    Some("Done".to_owned()),
                )
                .await?;
            h.clock.advance_ms(60_000);
            let s3 = h
                .service
                .sweep_inactivity_and_timers(h.guild_id, "Nebula", h.clock.now_epoch_ms())
                .await?;
            assert_eq!(s3.timers_closed, 1);
            assert_eq!(
                h.service.get_ticket(h.guild_id, t1.ticket.id).await?.status,
                TicketStatus::Closed
            );

            // Reopen, remove channel while offline -> reconcile closes orphan.
            h.service.reopen(h.guild_id, t1.ticket.id, &staff).await?;
            if let Ok(mut live) = h.channel_port.live_channels.lock() {
                live.remove(&t1.channel_id);
            }
            let rec = h
                .service
                .reconcile_guild_tickets(h.guild_id, h.clock.now_epoch_ms())
                .await?;
            assert_eq!(rec.orphaned_closed, 1);

            // Retention purge honors 90-day default.
            let future = h.clock.now_epoch_ms() + 91 * MS_PER_DAY;
            let purged = h
                .service
                .purge_expired_transcripts(h.guild_id, future, 100)
                .await?;
            assert!(purged >= 1);
            Ok::<_, Box<dyn std::error::Error>>(())
        })?;
        Ok(())
    }

    #[derive(Default)]
    struct MockAuditRepo(Mutex<Vec<AuditLogEntry>>);

    impl AuditLogRepo for MockAuditRepo {
        fn record_audit_log<'a>(
            &'a self,
            entry: &'a AuditLogEntry,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                self.0
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?
                    .push(entry.clone());
                Ok(())
            })
        }

        fn list_audit_logs(
            &self,
            guild_id: GuildId,
            limit: u32,
        ) -> BoxFuture<'_, Result<Vec<AuditLogEntry>, AppError>> {
            Box::pin(async move {
                let guard = self
                    .0
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                Ok(guard
                    .iter()
                    .filter(|e| e.guild_id == guild_id)
                    .take(usize::try_from(limit).unwrap_or(usize::MAX))
                    .cloned()
                    .collect())
            })
        }
    }

    async fn create_category_for_test(
        h: &Harness,
        admin: &ActorAuthority,
        name: &str,
        position: i32,
    ) -> Result<TicketCategory, AppError> {
        h.service
            .upsert_category(
                h.guild_id,
                admin,
                UpsertCategoryInput {
                    category_id: None,
                    name: name.to_owned(),
                    emoji: None,
                    description: None,
                    position,
                    custom_fields: Vec::new(),
                },
            )
            .await
    }

    #[test]
    fn edit_ticket_category_reassigns_renames_and_audits() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut h = setup_harness()?;
        let audit_repo = Arc::new(MockAuditRepo::default());
        h.service = h.service.with_audit_repo(audit_repo.clone());
        let admin = make_actor(1, vec![], true)?;
        let staff = make_actor(2, vec![h.staff_role], false)?;
        let member = make_actor(4, vec![], false)?;

        block_on(async {
            let support = create_category_for_test(&h, &admin, "General Support", 0).await?;
            h.clock.advance_ms(10);
            let billing = create_category_for_test(&h, &admin, "Billing & Refunds", 1).await?;

            let t1 = h
                .service
                .open_root_ticket(OpenRootTicketParams {
                    guild_id: h.guild_id,
                    author_id: member.user_id,
                    category_id: support.id,
                    subject: "Invoice question".to_owned(),
                    description: None,
                    custom_answers: Vec::new(),
                    parent_discord_category_id: None,
                })
                .await?;

            let edited = h
                .service
                .edit_ticket_category(h.guild_id, t1.ticket.id, &staff, "billing & refunds")
                .await?;
            assert_eq!(edited.previous_category_id, support.id);
            assert_eq!(edited.ticket.category_id, billing.id);
            assert_eq!(
                edited.renamed_channel_name.as_deref(),
                Some("billing-refunds-0001")
            );
            assert_eq!(
                h.channel_port
                    .renamed_channels
                    .lock()
                    .map_or(0, |r| r.len()),
                1
            );

            let audits = audit_repo.list_audit_logs(h.guild_id, 50).await?;
            assert!(audits.iter().any(|a| a.kind == "ticket.category_edit"));
            Ok::<_, Box<dyn std::error::Error>>(())
        })?;
        Ok(())
    }

    #[test]
    fn edit_ticket_category_enforces_guards_and_best_effort_rename()
    -> Result<(), Box<dyn std::error::Error>> {
        let h = setup_harness()?;
        let admin = make_actor(1, vec![], true)?;
        let staff = make_actor(2, vec![h.staff_role], false)?;
        let member = make_actor(4, vec![], false)?;

        block_on(async {
            let support = create_category_for_test(&h, &admin, "General Support", 0).await?;
            h.clock.advance_ms(10);
            let billing = create_category_for_test(&h, &admin, "Billing & Refunds", 1).await?;
            h.clock.advance_ms(10);
            let vip = create_category_for_test(&h, &admin, "💎", 2).await?;

            let t1 = h
                .service
                .open_root_ticket(OpenRootTicketParams {
                    guild_id: h.guild_id,
                    author_id: member.user_id,
                    category_id: billing.id,
                    subject: "Existing billing".to_owned(),
                    description: None,
                    custom_answers: Vec::new(),
                    parent_discord_category_id: None,
                })
                .await?;
            h.clock.advance_ms(10);
            let t2 = h
                .service
                .open_root_ticket(OpenRootTicketParams {
                    guild_id: h.guild_id,
                    author_id: member.user_id,
                    category_id: support.id,
                    subject: "Second ticket".to_owned(),
                    description: None,
                    custom_answers: Vec::new(),
                    parent_discord_category_id: None,
                })
                .await?;

            // Member without TicketsManage, same category, and unknown category are rejected.
            assert!(
                h.service
                    .edit_ticket_category(h.guild_id, t1.ticket.id, &member, "General Support")
                    .await
                    .is_err()
            );
            assert!(
                h.service
                    .edit_ticket_category(h.guild_id, t2.ticket.id, &staff, "General Support")
                    .await
                    .is_err()
            );
            assert!(
                h.service
                    .edit_ticket_category(h.guild_id, t2.ticket.id, &staff, "Missing")
                    .await
                    .is_err()
            );

            // Duplicate-active guard blocks moving t2 into Billing & Refunds.
            let dup_err = h
                .service
                .edit_ticket_category(h.guild_id, t2.ticket.id, &staff, &billing.id.to_string())
                .await
                .err()
                .ok_or("expected duplicate active rejection")?;
            assert!(matches!(
                dup_err,
                AppError::Domain(DomainError::Validation(ref msg))
                    if parse_duplicate_active_message(msg).is_some()
            ));

            // Best-effort channel rename: rate-limit error does not fail category update.
            h.channel_port
                .rename_should_fail
                .store(true, Ordering::SeqCst);
            let edited_with_warn = h
                .service
                .edit_ticket_category(h.guild_id, t2.ticket.id, &staff, &vip.id.to_string())
                .await?;
            assert_eq!(edited_with_warn.ticket.category_id, vip.id);
            assert_eq!(edited_with_warn.renamed_channel_name, None);
            assert_eq!(sanitize_ticket_channel_name("💎", 2), "ticket-0002");

            // Closed tickets reject category-edit.
            h.service
                .close(h.guild_id, t2.ticket.id, &staff, "Nebula", None, false)
                .await?;
            assert!(
                h.service
                    .edit_ticket_category(h.guild_id, t2.ticket.id, &staff, "General Support")
                    .await
                    .is_err()
            );
            Ok::<_, Box<dyn std::error::Error>>(())
        })?;
        Ok(())
    }

    #[test]
    fn decompress_html_gzip_rejects_oversized_payload() -> Result<(), AppError> {
        let len = usize::try_from(MAX_DECOMPRESSED_HTML_BYTES)
            .unwrap_or(16 * 1024 * 1024)
            .saturating_add(1_024);
        let bomb = "a".repeat(len);
        let compressed = compress_html_gzip(&bomb)?;
        let res = decompress_html_gzip(&compressed);
        assert!(matches!(res, Err(AppError::Storage(_))));
        Ok(())
    }
}
