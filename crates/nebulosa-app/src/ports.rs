//! Outbound hexagonal port contracts scoped strictly by `GuildId`.

use std::future::Future;
use std::pin::Pin;
use std::time::{SystemTime, UNIX_EPOCH};

use nebulosa_domain::{
    CategoryId, ChannelId, GuildConfig, GuildId, Infraction, InfractionId, InfractionKind,
    LeaderboardEntry, LeaderboardSort, Locale, MemberEconomy, MessageId, OutboxRecord, RoleId,
    Ticket, TicketCategory, TicketId, TicketNote, UserId,
};

use crate::AppError;

/// Dyn-compatible boxed async future returned by application ports.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Outbound port implemented by the dual-database persistence adapter.
pub trait StoragePort: Send + Sync {
    /// Returns the human-readable storage topology identifier.
    fn backend_name(&self) -> &'static str;
}

/// Outbound port implemented by the visual card renderer adapter.
pub trait RendererPort: Send + Sync {
    /// Reports whether animated WebP streaming is available.
    fn supports_animated_webp(&self) -> bool;
}

/// Guild-scoped configuration persistence repository.
pub trait GuildConfigRepo: Send + Sync {
    /// Fetches the persisted [`GuildConfig`] for `guild_id`, if present.
    fn get_guild_config(
        &self,
        guild_id: GuildId,
    ) -> BoxFuture<'_, Result<Option<GuildConfig>, AppError>>;

    /// Inserts or updates `config` and records an outbox mutation atomically.
    fn upsert_guild_config<'a>(
        &'a self,
        config: &'a GuildConfig,
    ) -> BoxFuture<'a, Result<(), AppError>>;
}

/// Guild-scoped support ticket, category, and note repository.
pub trait TicketRepo: Send + Sync {
    /// Persists a newly created [`Ticket`] atomically with its outbox record.
    fn create_ticket<'a>(&'a self, ticket: &'a Ticket) -> BoxFuture<'a, Result<(), AppError>>;

    /// Loads a ticket strictly scoped to `guild_id`.
    fn get_ticket(
        &self,
        guild_id: GuildId,
        ticket_id: TicketId,
    ) -> BoxFuture<'_, Result<Option<Ticket>, AppError>>;

    /// Finds a ticket by Discord `channel_id` within `guild_id`.
    fn get_ticket_by_channel(
        &self,
        guild_id: GuildId,
        channel_id: ChannelId,
    ) -> BoxFuture<'_, Result<Option<Ticket>, AppError>>;

    /// Finds an active (`Open` or `Claimed`) ticket by `author_id` and `category_id`.
    fn find_active_by_author_and_category(
        &self,
        guild_id: GuildId,
        author_id: UserId,
        category_id: CategoryId,
    ) -> BoxFuture<'_, Result<Option<Ticket>, AppError>>;

    /// Atomically reserves the next monotonic ticket sequence number for `guild_id`.
    fn next_sequence(&self, guild_id: GuildId) -> BoxFuture<'_, Result<u64, AppError>>;

    /// Updates an existing ticket atomically with its outbox record.
    fn update_ticket<'a>(&'a self, ticket: &'a Ticket) -> BoxFuture<'a, Result<(), AppError>>;

    /// Lists all active (`Open` or `Claimed`) tickets for `guild_id`.
    fn list_active_tickets(
        &self,
        guild_id: GuildId,
    ) -> BoxFuture<'_, Result<Vec<Ticket>, AppError>>;

    /// Lists ticket categories configured for `guild_id`.
    fn list_categories(
        &self,
        guild_id: GuildId,
    ) -> BoxFuture<'_, Result<Vec<TicketCategory>, AppError>>;

    /// Inserts or updates a [`TicketCategory`] atomically with its outbox record.
    fn upsert_category<'a>(
        &'a self,
        category: &'a TicketCategory,
    ) -> BoxFuture<'a, Result<(), AppError>>;

    /// Deletes a category belonging to `guild_id`, returning `true` if a row existed.
    fn delete_category(
        &self,
        guild_id: GuildId,
        category_id: CategoryId,
    ) -> BoxFuture<'_, Result<bool, AppError>>;

    /// Persists an internal [`TicketNote`].
    fn add_note<'a>(&'a self, note: &'a TicketNote) -> BoxFuture<'a, Result<(), AppError>>;

    /// Lists internal notes for `ticket_id` inside `guild_id`.
    fn list_notes(
        &self,
        guild_id: GuildId,
        ticket_id: TicketId,
    ) -> BoxFuture<'_, Result<Vec<TicketNote>, AppError>>;

    /// Deletes a note authored by `actor_id`, returning `true` if deleted.
    fn delete_note(
        &self,
        guild_id: GuildId,
        ticket_id: TicketId,
        note_id: u64,
        actor_id: UserId,
    ) -> BoxFuture<'_, Result<bool, AppError>>;
}

/// Guild-scoped moderation infractions repository.
pub trait ModerationRepo: Send + Sync {
    /// Persists a new [`Infraction`] atomically with its outbox event.
    fn record_infraction<'a>(
        &'a self,
        infraction: &'a Infraction,
    ) -> BoxFuture<'a, Result<(), AppError>>;

    /// Loads a single infraction scoped by `guild_id`.
    fn get_infraction(
        &self,
        guild_id: GuildId,
        infraction_id: InfractionId,
    ) -> BoxFuture<'_, Result<Option<Infraction>, AppError>>;

    /// Lists infractions for `guild_id` matching optional filters.
    fn list_infractions(
        &self,
        guild_id: GuildId,
        target_user_id: Option<UserId>,
        kind: Option<InfractionKind>,
        after_epoch_ms: Option<i64>,
    ) -> BoxFuture<'_, Result<Vec<Infraction>, AppError>>;

    /// Updates an infraction (for example setting `active = false`) atomically.
    fn update_infraction<'a>(
        &'a self,
        infraction: &'a Infraction,
    ) -> BoxFuture<'a, Result<(), AppError>>;

    /// Lists active timed infractions whose expiration timestamp is `<= now_ms`.
    fn list_expired_active(
        &self,
        now_ms: i64,
        limit: u32,
    ) -> BoxFuture<'_, Result<Vec<Infraction>, AppError>>;
}

/// Guild-scoped economy, XP, and deterministic leaderboard repository.
pub trait EconomyRepo: Send + Sync {
    /// Fetches a member's economy profile in `guild_id`, if any.
    fn get_member_economy(
        &self,
        guild_id: GuildId,
        user_id: UserId,
    ) -> BoxFuture<'_, Result<Option<MemberEconomy>, AppError>>;

    /// Persists an updated [`MemberEconomy`] row atomically with outbox sync.
    fn upsert_member_economy<'a>(
        &'a self,
        member: &'a MemberEconomy,
    ) -> BoxFuture<'a, Result<(), AppError>>;

    /// Returns a deterministically ordered leaderboard page scoped to `guild_id`.
    fn list_leaderboard(
        &self,
        guild_id: GuildId,
        sort: LeaderboardSort,
        limit: u32,
        offset: u32,
    ) -> BoxFuture<'_, Result<Vec<LeaderboardEntry>, AppError>>;

    /// Returns all ranked entries in `guild_id` for exact rank computation.
    fn list_all_member_scores(
        &self,
        guild_id: GuildId,
        sort: LeaderboardSort,
    ) -> BoxFuture<'_, Result<Vec<LeaderboardEntry>, AppError>>;
}

/// Transactional outbox repository draining local Turso writes to Supabase Postgres.
pub trait OutboxRepo: Send + Sync {
    /// Enqueues an outbox record and returns its monotonic local sequence number.
    fn enqueue<'a>(&'a self, record: &'a OutboxRecord) -> BoxFuture<'a, Result<u64, AppError>>;

    /// Fetches the oldest pending unsynced records up to `limit`.
    fn fetch_pending(&self, limit: u32) -> BoxFuture<'_, Result<Vec<OutboxRecord>, AppError>>;

    /// Marks the given outbox sequence numbers as synced at `synced_at_epoch_ms`.
    fn mark_synced<'a>(
        &'a self,
        seqs: &'a [u64],
        synced_at_epoch_ms: i64,
    ) -> BoxFuture<'a, Result<(), AppError>>;
}

/// Compressed self-contained HTML transcript store with retention support.
pub trait TranscriptStore: Send + Sync {
    /// Persists gzip-compressed HTML transcript bytes and returns its storage key.
    fn save_compressed_html<'a>(
        &'a self,
        guild_id: GuildId,
        ticket_id: TicketId,
        html_gzip: &'a [u8],
    ) -> BoxFuture<'a, Result<String, AppError>>;

    /// Loads compressed HTML bytes scoped to `guild_id`.
    fn load_compressed_html<'a>(
        &'a self,
        guild_id: GuildId,
        storage_key: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, AppError>>;

    /// Purges up to `limit` expired transcripts older than `cutoff_epoch_ms` in `guild_id`.
    fn purge_expired(
        &self,
        guild_id: GuildId,
        cutoff_epoch_ms: i64,
        limit: u32,
    ) -> BoxFuture<'_, Result<u64, AppError>>;
}

/// Discord gateway and REST action boundary.
pub trait DiscordGatewayPort: Send + Sync {
    /// Sends a message to a guild channel.
    fn send_channel_message<'a>(
        &'a self,
        guild_id: GuildId,
        channel_id: ChannelId,
        text: &'a str,
    ) -> BoxFuture<'a, Result<MessageId, AppError>>;

    /// Sends a direct message to a user.
    fn send_direct_message<'a>(
        &'a self,
        user_id: UserId,
        text: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>>;

    /// Applies a Discord member timeout.
    fn apply_timeout<'a>(
        &'a self,
        guild_id: GuildId,
        user_id: UserId,
        duration_secs: u64,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>>;

    /// Removes a Discord member timeout.
    fn remove_timeout<'a>(
        &'a self,
        guild_id: GuildId,
        user_id: UserId,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>>;

    /// Kicks a member from `guild_id`.
    fn kick_member<'a>(
        &'a self,
        guild_id: GuildId,
        user_id: UserId,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>>;

    /// Bans a member from `guild_id`.
    fn ban_member<'a>(
        &'a self,
        guild_id: GuildId,
        user_id: UserId,
        delete_message_seconds: u32,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>>;

    /// Unbans a user from `guild_id`.
    fn unban_member<'a>(
        &'a self,
        guild_id: GuildId,
        user_id: UserId,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>>;

    /// Adds and removes guild member roles atomically as permitted.
    fn sync_member_roles<'a>(
        &'a self,
        guild_id: GuildId,
        user_id: UserId,
        add_roles: &'a [RoleId],
        remove_roles: &'a [RoleId],
        reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>>;
}

/// Visual card category rendered by `nebulosa-render`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardKind {
    /// Member welcome card.
    Welcome {
        /// Member display name.
        username: String,
        /// Guild display name.
        guild_name: String,
    },
    /// Member goodbye card.
    Goodbye {
        /// Member display name.
        username: String,
        /// Guild display name.
        guild_name: String,
    },
    /// Member XP rank card.
    Rank {
        /// Member display name.
        username: String,
        /// Current level.
        level: u32,
        /// Total XP.
        xp: u64,
        /// 1-based rank, if ranked.
        rank: Option<u32>,
        /// Current coin balance.
        coins: u64,
        /// Guild XP curve base threshold for level 1.
        base_xp: u64,
    },
    /// `/banana` visual outcome card.
    Banana {
        /// Member display name.
        username: String,
        /// Asset filename (`banana_01..05.webp` or `dorada.webp`).
        asset_filename: String,
        /// Rolled banana length in centimeters.
        length_cm: u16,
        /// Whether the 1% golden branch triggered.
        is_dorada: bool,
    },
}

/// Request payload dispatched to [`CardRenderPort`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardRenderRequest {
    /// Guild tenant scope.
    pub guild_id: GuildId,
    /// Target locale controlling Han unification font ordering and copy.
    pub locale: Locale,
    /// Card template and parameters.
    pub kind: CardKind,
}

/// Encoded image format returned by [`CardRenderPort`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardFormat {
    /// Animated WebP stream.
    AnimatedWebp,
    /// Static PNG fallback.
    Png,
}

/// Rendered visual card bytes ready for Discord upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedCard {
    /// Encoded image payload.
    pub bytes: Vec<u8>,
    /// Output image format.
    pub format: CardFormat,
}

/// Bounded card rendering boundary.
pub trait CardRenderPort: Send + Sync {
    /// Reports whether animated WebP rendering is supported.
    fn supports_animated_webp(&self) -> bool;

    /// Renders a visual card for `request`.
    fn render_card(
        &self,
        request: CardRenderRequest,
    ) -> BoxFuture<'_, Result<RenderedCard, AppError>>;
}

/// Monotonic wall-clock time source for deterministic testing.
pub trait ClockPort: Send + Sync {
    /// Returns the current UTC timestamp in milliseconds since Unix epoch.
    fn now_epoch_ms(&self) -> i64;
}

/// Production [`ClockPort`] backed by [`SystemTime::now`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl ClockPort for SystemClock {
    fn now_epoch_ms(&self) -> i64 {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        i64::try_from(millis).unwrap_or(i64::MAX)
    }
}

/// Structured audit event persisted locally and mirrored to Supabase `audit_logs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditLogEntry {
    /// Monotonic event ID (`id` stored as signed bitcast/positive `i64`).
    pub id: u64,
    /// Owning guild ID.
    pub guild_id: GuildId,
    /// Structured event category (for example `"mod.ban"`, `"ticket.close"`, `"voice.join"`).
    pub kind: String,
    /// Actor user ID when known.
    pub actor_id: Option<UserId>,
    /// Target user ID when applicable.
    pub target_user_id: Option<UserId>,
    /// Related channel ID when applicable.
    pub channel_id: Option<ChannelId>,
    /// Concise human-readable event summary.
    pub summary: String,
    /// Optional structured JSON details payload.
    pub details_json: Option<String>,
    /// Event timestamp (UTC epoch ms).
    pub created_at_epoch_ms: i64,
}

/// Guild-scoped structured audit log repository.
pub trait AuditLogRepo: Send + Sync {
    /// Persists an [`AuditLogEntry`] atomically with its outbox record.
    fn record_audit_log<'a>(
        &'a self,
        entry: &'a AuditLogEntry,
    ) -> BoxFuture<'a, Result<(), AppError>>;

    /// Lists up to `limit` recent [`AuditLogEntry`] rows for `guild_id` (`created_at DESC, id DESC`).
    fn list_audit_logs(
        &self,
        guild_id: GuildId,
        limit: u32,
    ) -> BoxFuture<'_, Result<Vec<AuditLogEntry>, AppError>>;
}

/// Metadata for a Discord message attachment preserved inside HTML transcripts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivedAttachment {
    /// Original attachment filename.
    pub filename: String,
    /// Source Discord CDN URL metadata (not cloned into Storage).
    pub url: String,
    /// Attachment byte length.
    pub size_bytes: u64,
}

/// Archived Discord message snapshot for self-contained HTML transcript rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivedMessage {
    /// Discord message snowflake ID.
    pub id: MessageId,
    /// Author user ID.
    pub author_id: UserId,
    /// Author display tag or username at archival time.
    pub author_name: String,
    /// Whether author was a bot account.
    pub author_is_bot: bool,
    /// Message text content.
    pub content: String,
    /// Timestamp in UTC epoch milliseconds.
    pub created_at_epoch_ms: i64,
    /// Attached file metadata links.
    pub attachments: Vec<ArchivedAttachment>,
}

/// Rich Components V2 card and file delivery boundary over Discord REST.
pub trait CardDeliveryPort: Send + Sync {
    /// Sends a rendered visual card (`card.webp` or `card.png`) inside a V2 `Container` + `MediaGallery`.
    fn send_rendered_card<'a>(
        &'a self,
        channel_id: ChannelId,
        title: Option<&'a str>,
        body: &'a str,
        card: &'a RenderedCard,
        description: Option<&'a str>,
    ) -> BoxFuture<'a, Result<MessageId, AppError>>;

    /// Sends a Components V2 container with an attached file (`FileDisplay`) to a guild channel.
    fn send_v2_file<'a>(
        &'a self,
        channel_id: ChannelId,
        summary_markdown: &'a str,
        filename: &'a str,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<MessageId, AppError>>;

    /// Sends a direct message with an attached file (`FileDisplay`) in Components V2.
    fn send_dm_v2_file<'a>(
        &'a self,
        user_id: UserId,
        summary_markdown: &'a str,
        filename: &'a str,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<(), AppError>>;
}

/// Parameters for creating a private guild support ticket channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CreateTicketChannelParams<'a> {
    /// Guild owning the new ticket channel.
    pub guild_id: GuildId,
    /// Optional Discord category (`ChannelType::GuildCategory`) parent ID.
    pub parent_category_id: Option<ChannelId>,
    /// Discord text channel name (`ticket-0001`, `subticket-...`).
    pub channel_name: &'a str,
    /// Optional channel topic string.
    pub topic: Option<&'a str>,
    /// Ticket requester user granted read/write access.
    pub author_id: UserId,
    /// Staff roles granted read/write + `MANAGE_MESSAGES`.
    pub staff_role_ids: &'a [RoleId],
    /// Discord audit-log reason string.
    pub reason: &'a str,
}

/// Channel permission lock, private ticket channel lifecycle, and history archival boundary.
pub trait TicketChannelPort: Send + Sync {
    /// Locks (`locked = true`) or unlocks (`locked = false`) `@everyone` `SEND_MESSAGES` in `channel_id`.
    fn set_channel_locked<'a>(
        &'a self,
        guild_id: GuildId,
        channel_id: ChannelId,
        locked: bool,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>>;

    /// Creates a private guild text channel under optional `parent_category_id` granting
    /// view/send access to `author_id` and `staff_role_ids` while denying `@everyone`.
    fn create_ticket_channel<'a>(
        &'a self,
        params: CreateTicketChannelParams<'a>,
    ) -> BoxFuture<'a, Result<ChannelId, AppError>>;

    /// Deletes a guild channel cleanly (used on confirmed ticket deletion/close cleanup).
    fn delete_channel<'a>(
        &'a self,
        channel_id: ChannelId,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>>;

    /// Renames a guild channel (best-effort, e.g. on ticket category reassignment).
    fn rename_channel<'a>(
        &'a self,
        _channel_id: ChannelId,
        _new_name: &'a str,
        _reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async { Ok(()) })
    }

    /// Checks whether `channel_id` still exists on Discord (`Ok(false)` on 404).
    fn channel_exists(&self, channel_id: ChannelId) -> BoxFuture<'_, Result<bool, AppError>>;

    /// Fetches up to `limit` chronological messages from `channel_id` for transcript generation.
    fn fetch_recent_messages(
        &self,
        channel_id: ChannelId,
        limit: u16,
    ) -> BoxFuture<'_, Result<Vec<ArchivedMessage>, AppError>>;
}
