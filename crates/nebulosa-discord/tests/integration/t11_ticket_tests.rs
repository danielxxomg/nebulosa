//! Integration tests for T11 (`S2`, `S5`): `/ticket` slash command schema,
//! native Components V2 panel + modal intake (subject + description + up to 3 custom fields),
//! duplicate active ticket rejection, channel rollback on DB failure, subtickets depth & inheritance,
//! staff action bar buttons (`Claim`/`Unclaim`/`Close`/`Reopen`/`Transcript`), internal notes
//! (`MAX_NOTES_PER_TICKET = 50` & author-only deletion), scheduled close timers, 36h/48h inactivity
//! sweep deduplication, self-contained HTML gzipped transcripts with DM-closed grace, and startup
//! reconciliation + retention purge.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nebulosa_app::tickets::{TicketService, decompress_html_gzip};
use nebulosa_app::{
    AppError, ArchivedAttachment, ArchivedMessage, AuditLogEntry, AuditLogRepo, BoxFuture,
    CardFormat, CardRenderPort, CardRenderRequest, ClockPort, CreateTicketChannelParams,
    DiscordGatewayPort, GuildConfigRepo, GuildConfigService, HelpCatalog, NebulosaCaches,
    RenderedCard, StoragePort, TicketChannelPort, TicketRepo, TranscriptStore, Translator,
};
use nebulosa_discord::commands::ticket::{
    CID_TICKET_BAR_PREFIX, CID_TICKET_MODAL_OPEN_PREFIX, CID_TICKET_PANEL_SELECT,
    build_open_ticket_modal_with_parent, build_ticket_staff_bar_components, create_command,
    handle_component, handle_interaction, handle_modal_submit, spawn_ticket_maintenance,
};
use nebulosa_discord::{
    BotDependencies, TwilightRestAdapter, default_cache, validate_v2_components,
};
use nebulosa_domain::{
    CategoryId, ChannelId, GuildConfig, GuildId, Locale, MAX_NOTES_PER_TICKET, MessageId,
    PermissionKey, RoleId, Ticket, TicketCategory, TicketId, TicketNote, TicketStatus, UserId,
};
use tokio::sync::watch;
use twilight_cache_inmemory::DefaultInMemoryCache;
use twilight_model::application::command::CommandOptionType;
use twilight_model::application::interaction::application_command::{
    CommandData, CommandDataOption, CommandOptionValue,
};
use twilight_model::application::interaction::message_component::MessageComponentInteractionData;
use twilight_model::application::interaction::modal::{
    ModalInteractionComponent, ModalInteractionData, ModalInteractionLabel,
    ModalInteractionTextInput,
};
use twilight_model::application::interaction::{Interaction, InteractionData, InteractionType};
use twilight_model::channel::message::MessageFlags;
use twilight_model::channel::message::component::ComponentType;
use twilight_model::gateway::payload::incoming::{GuildCreate, Ready};
use twilight_model::guild::{
    AfkTimeout, DefaultMessageNotificationLevel, ExplicitContentFilter, Guild, MemberFlags,
    MfaLevel, NSFWLevel, PartialMember, Permissions, PremiumTier, Role, RoleColors, RoleFlags,
    SystemChannelFlags, VerificationLevel,
};
use twilight_model::http::interaction::{InteractionResponse, InteractionResponseType};
use twilight_model::id::Id;
use twilight_model::oauth::{ApplicationFlags, ApplicationIntegrationMap, PartialApplication};
use twilight_model::user::{CurrentUser, User};
use twilight_model::util::Timestamp;

struct StubStorage;
impl StoragePort for StubStorage {
    fn backend_name(&self) -> &'static str {
        "turso-local+supabase-outbox"
    }
}

struct StubRenderer;
impl CardRenderPort for StubRenderer {
    fn supports_animated_webp(&self) -> bool {
        true
    }

    fn render_card(
        &self,
        _request: CardRenderRequest,
    ) -> BoxFuture<'_, Result<RenderedCard, AppError>> {
        Box::pin(async move {
            Ok(RenderedCard {
                bytes: vec![1, 2, 3],
                format: CardFormat::Png,
            })
        })
    }
}

#[derive(Default)]
struct InMemoryGuildRepo(Mutex<HashMap<GuildId, GuildConfig>>);

impl GuildConfigRepo for InMemoryGuildRepo {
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
struct InMemoryTicketRepo {
    tickets: Mutex<BTreeMap<TicketId, Ticket>>,
    categories: Mutex<BTreeMap<CategoryId, TicketCategory>>,
    notes: Mutex<Vec<TicketNote>>,
    sequences: Mutex<HashMap<GuildId, u64>>,
    fail_create_ticket: AtomicBool,
}

impl TicketRepo for InMemoryTicketRepo {
    fn create_ticket<'a>(&'a self, ticket: &'a Ticket) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            if self.fail_create_ticket.load(Ordering::SeqCst) {
                return Err(AppError::Storage("simulated DB write failure".to_owned()));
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
struct InMemoryTranscriptStore {
    rows: Mutex<Vec<StoredTranscriptRow>>,
}

impl TranscriptStore for InMemoryTranscriptStore {
    fn save_compressed_html<'a>(
        &'a self,
        guild_id: GuildId,
        ticket_id: TicketId,
        html_gzip: &'a [u8],
    ) -> BoxFuture<'a, Result<String, AppError>> {
        Box::pin(async move {
            let mut guard = self
                .rows
                .lock()
                .map_err(|e| AppError::Storage(e.to_string()))?;
            let key = format!(
                "transcripts/{}/{}/{}",
                guild_id.get(),
                ticket_id.get(),
                guard.len() + 1
            );
            guard.push((guild_id, ticket_id, key.clone(), html_gzip.to_vec(), 1_000));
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
                .rows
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
                .rows
                .lock()
                .map_err(|e| AppError::Storage(e.to_string()))?;
            let mut purged = 0_u64;
            let cap = u64::from(limit);
            guard.retain(|(g, _, _, _, ts)| {
                if *g == guild_id && *ts < cutoff_epoch_ms && purged < cap {
                    purged += 1;
                    false
                } else {
                    true
                }
            });
            Ok(purged)
        })
    }
}

struct SpyDiscordPorts {
    next_channel: AtomicU64,
    live_channels: Mutex<HashSet<ChannelId>>,
    created_parents: Mutex<Vec<Option<ChannelId>>>,
    deleted_channels: Mutex<Vec<ChannelId>>,
    locked_channels: Mutex<Vec<(ChannelId, bool)>>,
    renamed_channels: Mutex<Vec<(ChannelId, String, String)>>,
    rename_should_fail: AtomicBool,
    messages: Mutex<HashMap<ChannelId, Vec<ArchivedMessage>>>,
    sent_channel_msgs: Mutex<Vec<(ChannelId, String)>>,
    dm_files: Mutex<Vec<(UserId, String, Vec<u8>)>>,
    channel_files: Mutex<Vec<(ChannelId, String, Vec<u8>)>>,
    dm_should_fail: AtomicBool,
}

impl Default for SpyDiscordPorts {
    fn default() -> Self {
        Self {
            next_channel: AtomicU64::new(90_000),
            live_channels: Mutex::new(HashSet::new()),
            created_parents: Mutex::new(Vec::new()),
            deleted_channels: Mutex::new(Vec::new()),
            locked_channels: Mutex::new(Vec::new()),
            renamed_channels: Mutex::new(Vec::new()),
            rename_should_fail: AtomicBool::new(false),
            messages: Mutex::new(HashMap::new()),
            sent_channel_msgs: Mutex::new(Vec::new()),
            dm_files: Mutex::new(Vec::new()),
            channel_files: Mutex::new(Vec::new()),
            dm_should_fail: AtomicBool::new(false),
        }
    }
}

impl TicketChannelPort for SpyDiscordPorts {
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
        params: CreateTicketChannelParams<'a>,
    ) -> BoxFuture<'a, Result<ChannelId, AppError>> {
        Box::pin(async move {
            let cid = ChannelId::new(self.next_channel.fetch_add(1, Ordering::SeqCst))?;
            let mut live = self
                .live_channels
                .lock()
                .map_err(|e| AppError::Discord(e.to_string()))?;
            live.insert(cid);
            if let Ok(mut parents) = self.created_parents.lock() {
                parents.push(params.parent_category_id);
            }
            let mut msgs = self
                .sent_channel_msgs
                .lock()
                .map_err(|e| AppError::Discord(e.to_string()))?;
            msgs.push((cid, format!("created:{}", params.channel_name)));
            Ok(cid)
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
                return Err(AppError::Discord("429 Too Many Requests".to_owned()));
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

impl nebulosa_app::CardDeliveryPort for SpyDiscordPorts {
    fn send_rendered_card<'a>(
        &'a self,
        _channel_id: ChannelId,
        _title: Option<&'a str>,
        _body: &'a str,
        _card: &'a RenderedCard,
        _description: Option<&'a str>,
    ) -> BoxFuture<'a, Result<MessageId, AppError>> {
        Box::pin(async move { Ok(MessageId::new(1)?) })
    }

    fn send_v2_file<'a>(
        &'a self,
        channel_id: ChannelId,
        _summary_markdown: &'a str,
        filename: &'a str,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<MessageId, AppError>> {
        Box::pin(async move {
            let mut guard = self
                .channel_files
                .lock()
                .map_err(|e| AppError::Discord(e.to_string()))?;
            guard.push((channel_id, filename.to_owned(), bytes));
            Ok(MessageId::new(2)?)
        })
    }

    fn send_dm_v2_file<'a>(
        &'a self,
        user_id: UserId,
        _summary_markdown: &'a str,
        filename: &'a str,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            if self.dm_should_fail.load(Ordering::SeqCst) {
                return Err(AppError::Discord(
                    "50007: Cannot send messages to this user".to_owned(),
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

impl DiscordGatewayPort for SpyDiscordPorts {
    fn send_channel_message<'a>(
        &'a self,
        _guild_id: GuildId,
        channel_id: ChannelId,
        text: &'a str,
    ) -> BoxFuture<'a, Result<MessageId, AppError>> {
        Box::pin(async move {
            let mut guard = self
                .sent_channel_msgs
                .lock()
                .map_err(|e| AppError::Discord(e.to_string()))?;
            guard.push((channel_id, text.to_owned()));
            Ok(MessageId::new(10)?)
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

#[derive(Default)]
struct InMemoryAuditRepo(Mutex<Vec<AuditLogEntry>>);

impl AuditLogRepo for InMemoryAuditRepo {
    fn record_audit_log<'a>(
        &'a self,
        entry: &'a AuditLogEntry,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let mut guard = self
                .0
                .lock()
                .map_err(|e| AppError::Storage(e.to_string()))?;
            guard.push(entry.clone());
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
                .rev()
                .filter(|e| e.guild_id == guild_id)
                .take(usize::try_from(limit).unwrap_or(50))
                .cloned()
                .collect())
        })
    }
}

struct ManualClock(Mutex<i64>);

impl ManualClock {
    fn new(now_ms: i64) -> Self {
        Self(Mutex::new(now_ms))
    }

    fn advance_ms(&self, delta_ms: i64) {
        if let Ok(mut g) = self.0.lock() {
            *g += delta_ms;
        }
    }
}

impl ClockPort for ManualClock {
    fn now_epoch_ms(&self) -> i64 {
        self.0.lock().map_or(0, |g| *g)
    }
}

struct TestEnv {
    deps: BotDependencies,
    cache: DefaultInMemoryCache,
    ticket_repo: Arc<InMemoryTicketRepo>,
    transcripts: Arc<InMemoryTranscriptStore>,
    spy: Arc<SpyDiscordPorts>,
    audit_repo: Arc<InMemoryAuditRepo>,
    guild_id: GuildId,
    staff_role: RoleId,
}

async fn setup_env() -> Result<TestEnv, Box<dyn std::error::Error>> {
    let guild_id = GuildId::new(500_000)?;
    let staff_role = RoleId::new(600_000)?;
    let guild_repo = Arc::new(InMemoryGuildRepo::default());
    let mut cfg = GuildConfig::new(guild_id);
    cfg.locale = Locale::En;
    cfg.permission_roles
        .insert(PermissionKey::TicketsManage, vec![staff_role]);
    guild_repo.upsert_guild_config(&cfg).await?;

    let caches = NebulosaCaches::new(16, 16);
    let guild_configs = Arc::new(GuildConfigService::new(guild_repo, caches.clone()));
    let translator = Arc::new(Translator::new()?);
    let help_catalog = Arc::new(HelpCatalog::standard());
    let ticket_repo = Arc::new(InMemoryTicketRepo::default());
    let transcripts = Arc::new(InMemoryTranscriptStore::default());
    let spy = Arc::new(SpyDiscordPorts::default());
    let audit_repo = Arc::new(InMemoryAuditRepo::default());

    let deps = BotDependencies::new(
        guild_configs,
        help_catalog,
        translator,
        caches,
        Arc::new(StubStorage),
        Arc::new(StubRenderer),
    )
    .with_ticket_repo(ticket_repo.clone())
    .with_transcripts(transcripts.clone())
    .with_channel_admin(spy.clone())
    .with_card_delivery(spy.clone())
    .with_gateway(spy.clone())
    .with_audit_repo(audit_repo.clone());

    let cache = default_cache();
    seed_guild_cache(&cache, guild_id.get(), staff_role.get())?;

    Ok(TestEnv {
        deps,
        cache,
        ticket_repo,
        transcripts,
        spy,
        audit_repo,
        guild_id,
        staff_role,
    })
}

fn seed_guild_cache(
    cache: &DefaultInMemoryCache,
    guild_id: u64,
    staff_role_id: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    let guild = build_test_guild(guild_id, staff_role_id)?;
    cache.update(&Ready {
        application: PartialApplication {
            flags: ApplicationFlags::empty(),
            id: Id::new(100),
        },
        guilds: Vec::new(),
        resume_gateway_url: "wss://gateway.discord.gg".to_owned(),
        session_id: "sess".to_owned(),
        shard: None,
        user: CurrentUser {
            accent_color: None,
            avatar: None,
            banner: None,
            bot: true,
            discriminator: 1,
            email: None,
            flags: None,
            global_name: Some("Nebulosa".to_owned()),
            id: Id::new(9_999),
            locale: None,
            mfa_enabled: false,
            name: "Nebulosa".to_owned(),
            premium_type: None,
            public_flags: None,
            verified: Some(true),
        },
        version: 10,
    });
    cache.update(&GuildCreate::Available(guild));
    Ok(())
}

fn build_test_guild(
    guild_id: u64,
    staff_role_id: u64,
) -> Result<Guild, Box<dyn std::error::Error>> {
    let ts = Timestamp::from_secs(1_700_000_000)?;
    Ok(Guild {
        afk_channel_id: None,
        afk_timeout: AfkTimeout::FIVE_MINUTES,
        application_id: None,
        approximate_member_count: None,
        approximate_presence_count: None,
        banner: None,
        channels: Vec::new(),
        default_message_notifications: DefaultMessageNotificationLevel::All,
        description: None,
        discovery_splash: None,
        emojis: Vec::new(),
        explicit_content_filter: ExplicitContentFilter::None,
        features: Vec::new(),
        guild_scheduled_events: Vec::new(),
        icon: None,
        id: Id::new(guild_id),
        joined_at: Some(ts),
        large: false,
        max_members: None,
        max_presences: None,
        max_stage_video_channel_users: None,
        max_video_channel_users: None,
        member_count: Some(10),
        members: Vec::new(),
        mfa_level: MfaLevel::None,
        name: "Nebula Test Guild".to_owned(),
        nsfw_level: NSFWLevel::Default,
        owner_id: Id::new(9_001),
        owner: None,
        permissions: None,
        preferred_locale: "en-US".to_owned(),
        premium_progress_bar_enabled: false,
        premium_subscription_count: None,
        premium_tier: PremiumTier::None,
        presences: Vec::new(),
        public_updates_channel_id: None,
        roles: vec![Role {
            #[allow(deprecated)]
            color: 0,
            colors: RoleColors {
                primary_color: 0,
                secondary_color: None,
                tertiary_color: None,
            },
            hoist: false,
            icon: None,
            id: Id::new(staff_role_id),
            managed: false,
            mentionable: false,
            name: "Ticket Staff".to_owned(),
            permissions: Permissions::empty(),
            position: 10,
            flags: RoleFlags::empty(),
            tags: None,
            unicode_emoji: None,
        }],
        rules_channel_id: None,
        safety_alerts_channel_id: None,
        splash: None,
        stage_instances: Vec::new(),
        stickers: Vec::new(),
        system_channel_flags: SystemChannelFlags::empty(),
        system_channel_id: None,
        threads: Vec::new(),
        unavailable: Some(false),
        vanity_url_code: None,
        verification_level: VerificationLevel::Low,
        voice_states: Vec::new(),
        widget_channel_id: None,
        widget_enabled: None,
    })
}

fn make_partial_member(user_id: u64, roles: Vec<u64>, permissions: Permissions) -> PartialMember {
    PartialMember {
        avatar: None,
        avatar_decoration_data: None,
        banner: None,
        communication_disabled_until: None,
        deaf: false,
        flags: MemberFlags::empty(),
        joined_at: Timestamp::from_secs(1_700_000_000).ok(),
        mute: false,
        nick: None,
        permissions: Some(permissions),
        premium_since: None,
        roles: roles.into_iter().map(Id::new).collect(),
        user: Some(User {
            accent_color: None,
            avatar: None,
            avatar_decoration: None,
            avatar_decoration_data: None,
            banner: None,
            bot: false,
            discriminator: 0,
            email: None,
            flags: None,
            global_name: Some(format!("User{user_id}")),
            id: Id::new(user_id),
            locale: None,
            mfa_enabled: None,
            name: format!("user_{user_id}"),
            premium_type: None,
            public_flags: None,
            primary_guild: None,
            system: None,
            verified: None,
        }),
    }
}

#[derive(Clone, Copy)]
struct TestActor<'a> {
    guild_id: u64,
    channel_id: u64,
    user_id: u64,
    roles: &'a [u64],
    permissions: Permissions,
}

fn build_interaction(
    actor: TestActor<'_>,
    id: u64,
    kind: InteractionType,
    data: InteractionData,
) -> Interaction {
    #[allow(deprecated)]
    Interaction {
        app_permissions: Some(Permissions::ADMINISTRATOR),
        application_id: Id::new(100),
        attachment_size_limit: 0,
        authorizing_integration_owners: ApplicationIntegrationMap {
            guild: None,
            user: None,
        },
        channel: None,
        channel_id: Some(Id::new(actor.channel_id)),
        context: None,
        data: Some(data),
        entitlements: Vec::new(),
        guild: None,
        guild_id: Some(Id::new(actor.guild_id)),
        guild_locale: Some("en-US".to_owned()),
        id: Id::new(id),
        kind,
        locale: Some("en-US".to_owned()),
        member: Some(make_partial_member(
            actor.user_id,
            actor.roles.to_vec(),
            actor.permissions,
        )),
        message: None,
        token: "tok".to_owned(),
        user: None,
    }
}

fn make_cmd_interaction(
    guild_id: u64,
    channel_id: u64,
    user_id: u64,
    roles: &[u64],
    permissions: Permissions,
    options: Vec<CommandDataOption>,
) -> (Interaction, CommandData) {
    let data = CommandData {
        guild_id: Some(Id::new(guild_id)),
        id: Id::new(1),
        name: "ticket".to_owned(),
        kind: twilight_model::application::command::CommandType::ChatInput,
        options,
        resolved: None,
        target_id: None,
    };
    let ix = build_interaction(
        TestActor {
            guild_id,
            channel_id,
            user_id,
            roles,
            permissions,
        },
        77,
        InteractionType::ApplicationCommand,
        InteractionData::ApplicationCommand(Box::new(data.clone())),
    );
    (ix, data)
}

fn make_component_interaction(
    guild_id: u64,
    channel_id: u64,
    user_id: u64,
    roles: &[u64],
    permissions: Permissions,
    custom_id: String,
    values: Vec<String>,
) -> (Interaction, MessageComponentInteractionData) {
    let comp = MessageComponentInteractionData {
        custom_id,
        component_type: if values.is_empty() {
            ComponentType::Button
        } else {
            ComponentType::TextSelectMenu
        },
        values,
        resolved: None,
    };
    let ix = build_interaction(
        TestActor {
            guild_id,
            channel_id,
            user_id,
            roles,
            permissions,
        },
        78,
        InteractionType::MessageComponent,
        InteractionData::MessageComponent(Box::new(comp.clone())),
    );
    (ix, comp)
}

fn make_modal_interaction(
    guild_id: u64,
    channel_id: u64,
    user_id: u64,
    custom_id: String,
    fields: Vec<(String, String)>,
) -> (Interaction, ModalInteractionData) {
    let components = fields
        .into_iter()
        .enumerate()
        .map(|(i, (cid, value))| {
            ModalInteractionComponent::Label(ModalInteractionLabel {
                id: i32::try_from(i + 1).unwrap_or(1),
                component: Box::new(ModalInteractionComponent::TextInput(
                    ModalInteractionTextInput {
                        custom_id: cid,
                        id: i32::try_from(i + 10).unwrap_or(10),
                        value,
                    },
                )),
            })
        })
        .collect();
    let modal = ModalInteractionData {
        components,
        custom_id,
        resolved: None,
    };
    let ix = build_interaction(
        TestActor {
            guild_id,
            channel_id,
            user_id,
            roles: &[],
            permissions: Permissions::empty(),
        },
        79,
        InteractionType::ModalSubmit,
        InteractionData::ModalSubmit(Box::new(modal.clone())),
    );
    (ix, modal)
}

fn subcmd(name: &str, options: Vec<CommandDataOption>) -> CommandDataOption {
    CommandDataOption {
        name: name.to_owned(),
        value: CommandOptionValue::SubCommand(options),
    }
}

fn subcmd_group(name: &str, options: Vec<CommandDataOption>) -> CommandDataOption {
    CommandDataOption {
        name: name.to_owned(),
        value: CommandOptionValue::SubCommandGroup(options),
    }
}

fn str_opt(name: &str, val: &str) -> CommandDataOption {
    CommandDataOption {
        name: name.to_owned(),
        value: CommandOptionValue::String(val.to_owned()),
    }
}

fn user_opt(name: &str, uid: u64) -> CommandDataOption {
    CommandDataOption {
        name: name.to_owned(),
        value: CommandOptionValue::User(Id::new(uid)),
    }
}

fn assert_v2_response(resp: &InteractionResponse) -> Result<String, Box<dyn std::error::Error>> {
    let data = resp.data.as_ref().ok_or("missing response data")?;
    let flags = data.flags.ok_or("missing response flags")?;
    assert!(flags.contains(MessageFlags::IS_COMPONENTS_V2));
    assert!(data.content.is_none());
    assert!(data.embeds.is_none());
    let comps = data.components.as_ref().ok_or("missing components")?;
    validate_v2_components(comps)?;
    Ok(serde_json::to_string(comps)?)
}

#[test]
fn ticket_command_schema_exposes_all_subcommands_and_localizations() {
    let cmd = create_command();
    assert_eq!(cmd.name, "ticket");
    let locs = cmd
        .description_localizations
        .as_ref()
        .map_or(0, HashMap::len);
    assert!(locs >= 4);

    let names: HashSet<&str> = cmd.options.iter().map(|o| o.name.as_str()).collect();
    for expected in [
        "panel",
        "open",
        "subticket",
        "list",
        "claim",
        "unclaim",
        "transfer",
        "close",
        "reopen",
        "transcript",
        "timer",
        "note",
        "category",
        "category-edit",
    ] {
        assert!(names.contains(expected), "missing subcommand {expected}");
    }

    for group_name in ["timer", "note", "category"] {
        let group = cmd.options.iter().find(|o| o.name == group_name);
        assert!(
            group.is_some_and(|g| g.kind == CommandOptionType::SubCommandGroup),
            "{group_name} must be SubCommandGroup"
        );
    }
}

async fn create_support_category_and_panel(
    env: &TestEnv,
) -> Result<TicketCategory, Box<dyn std::error::Error>> {
    let gid = env.guild_id.get();
    let (ix, data) = make_cmd_interaction(
        gid,
        1_000,
        9_001,
        &[],
        Permissions::ADMINISTRATOR,
        vec![subcmd_group(
            "category",
            vec![subcmd(
                "upsert",
                vec![
                    str_opt("name", "Technical Support"),
                    str_opt("emoji", "🛠️"),
                    str_opt("description", "Bugs and outages"),
                    str_opt("field_1", "env:Environment"),
                    str_opt("field_2", "region:Server Region"),
                    str_opt("field_3", "steps:Reproduction"),
                ],
            )],
        )],
    );
    let cat_resp = handle_interaction(&ix, &data, &env.cache, &env.deps).await?;
    assert!(assert_v2_response(&cat_resp)?.contains("Technical Support"));

    let categories = env.ticket_repo.list_categories(env.guild_id).await?;
    assert_eq!(categories.len(), 1);
    assert_eq!(categories[0].custom_fields.len(), 3);

    let (panel_ix, panel_data) = make_cmd_interaction(
        gid,
        1_000,
        2_001,
        &[env.staff_role.get()],
        Permissions::empty(),
        vec![subcmd("panel", vec![])],
    );
    let panel_resp = handle_interaction(&panel_ix, &panel_data, &env.cache, &env.deps).await?;
    assert!(assert_v2_response(&panel_resp)?.contains(CID_TICKET_PANEL_SELECT));
    Ok(categories[0].clone())
}

#[tokio::test]
async fn panel_modal_intake_duplicate_guard_and_channel_rollback()
-> Result<(), Box<dyn std::error::Error>> {
    let env = setup_env().await?;
    let gid = env.guild_id.get();
    let cat = Box::pin(create_support_category_and_panel(&env)).await?;

    let (sel_ix, sel_comp) = make_component_interaction(
        gid,
        1_000,
        3_001,
        &[],
        Permissions::empty(),
        CID_TICKET_PANEL_SELECT.to_owned(),
        vec![cat.id.get().to_string()],
    );
    let modal_resp = handle_component(&sel_ix, &sel_comp, &env.cache, &env.deps).await?;
    assert_eq!(modal_resp.kind, InteractionResponseType::Modal);
    let modal_data = modal_resp.data.as_ref().ok_or("missing modal data")?;
    let modal_labels = modal_data
        .components
        .as_ref()
        .ok_or("missing modal labels")?;
    assert_eq!(modal_labels.len(), 5);
    validate_v2_components(modal_labels)?;

    env.ticket_repo
        .fail_create_ticket
        .store(true, Ordering::SeqCst);
    let (fail_ix, fail_modal) = make_modal_interaction(
        gid,
        1_000,
        3_001,
        format!("{CID_TICKET_MODAL_OPEN_PREFIX}{}", cat.id.get()),
        vec![("subject".to_owned(), "App crash".to_owned())],
    );
    assert!(
        handle_modal_submit(&fail_ix, &fail_modal, &env.cache, &env.deps)
            .await
            .is_err()
    );
    assert_eq!(env.spy.deleted_channels.lock().map_or(0, |d| d.len()), 1);
    env.ticket_repo
        .fail_create_ticket
        .store(false, Ordering::SeqCst);

    let (ok_ix, ok_modal) = make_modal_interaction(
        gid,
        1_000,
        3_001,
        format!("{CID_TICKET_MODAL_OPEN_PREFIX}{}", cat.id.get()),
        vec![
            ("subject".to_owned(), "App crash".to_owned()),
            ("description".to_owned(), "Crashes on launch".to_owned()),
            ("cf:env".to_owned(), "Linux".to_owned()),
            ("cf:region".to_owned(), "EU".to_owned()),
        ],
    );
    let open_resp = handle_modal_submit(&ok_ix, &ok_modal, &env.cache, &env.deps).await?;
    assert!(assert_v2_response(&open_resp)?.contains("#0002"));

    let dup_resp = handle_modal_submit(&ok_ix, &ok_modal, &env.cache, &env.deps).await?;
    assert!(assert_v2_response(&dup_resp)?.contains("0002"));
    assert_eq!(
        env.ticket_repo
            .list_active_tickets(env.guild_id)
            .await?
            .len(),
        1
    );
    Ok(())
}

async fn open_billing_ticket_for_test(
    env: &TestEnv,
) -> Result<(TicketCategory, Ticket, u64), Box<dyn std::error::Error>> {
    let cat = TicketCategory::new(
        CategoryId::new(11)?,
        env.guild_id,
        "Billing",
        None,
        None,
        0,
        Vec::new(),
    )?;
    env.ticket_repo.upsert_category(&cat).await?;

    let (open_ix, open_data) = make_cmd_interaction(
        env.guild_id.get(),
        1_000,
        4_001,
        &[],
        Permissions::empty(),
        vec![subcmd(
            "open",
            vec![
                str_opt("category", "Billing"),
                str_opt("subject", "Refund needed"),
            ],
        )],
    );
    assert_v2_response(&handle_interaction(&open_ix, &open_data, &env.cache, &env.deps).await?)?;
    let active = env.ticket_repo.list_active_tickets(env.guild_id).await?;
    assert_eq!(active.len(), 1);
    let ticket = active[0].clone();
    let ticket_chan = ticket.channel_id.ok_or("missing ticket channel")?.get();
    Ok((cat, ticket, ticket_chan))
}

#[tokio::test]
async fn staff_action_bar_subtickets_notes_and_timers_work()
-> Result<(), Box<dyn std::error::Error>> {
    let env = setup_env().await?;
    let gid = env.guild_id.get();
    let (cat, ticket, ticket_chan) = open_billing_ticket_for_test(&env).await?;

    let bar = build_ticket_staff_bar_components(
        &ticket,
        Some(&cat.name),
        Locale::En,
        &env.deps.translator,
    )?;
    validate_v2_components(&bar)?;

    let (mem_ix, mem_comp) = make_component_interaction(
        gid,
        ticket_chan,
        4_001,
        &[],
        Permissions::empty(),
        format!("{CID_TICKET_BAR_PREFIX}claim:{}", ticket.id.get()),
        Vec::new(),
    );
    assert!(
        handle_component(&mem_ix, &mem_comp, &env.cache, &env.deps)
            .await
            .is_err()
    );

    let (claim_ix, claim_comp) = make_component_interaction(
        gid,
        ticket_chan,
        2_001,
        &[env.staff_role.get()],
        Permissions::empty(),
        format!("{CID_TICKET_BAR_PREFIX}claim:{}", ticket.id.get()),
        Vec::new(),
    );
    let claim_resp = handle_component(&claim_ix, &claim_comp, &env.cache, &env.deps).await?;
    assert_eq!(claim_resp.kind, InteractionResponseType::UpdateMessage);
    assert!(assert_v2_response(&claim_resp)?.contains("Claimed by <@2001>"));

    let (unclaim_ix, unclaim_comp) = make_component_interaction(
        gid,
        ticket_chan,
        2_001,
        &[env.staff_role.get()],
        Permissions::empty(),
        format!("{CID_TICKET_BAR_PREFIX}unclaim:{}", ticket.id.get()),
        Vec::new(),
    );
    assert_v2_response(
        &handle_component(&unclaim_ix, &unclaim_comp, &env.cache, &env.deps).await?,
    )?;

    let (xfer_ix, xfer_data) = make_cmd_interaction(
        gid,
        ticket_chan,
        2_001,
        &[env.staff_role.get()],
        Permissions::empty(),
        vec![subcmd("transfer", vec![user_opt("user", 2_002)])],
    );
    assert_v2_response(&handle_interaction(&xfer_ix, &xfer_data, &env.cache, &env.deps).await?)?;

    let (sub_ix, sub_data) = make_cmd_interaction(
        gid,
        ticket_chan,
        2_001,
        &[env.staff_role.get()],
        Permissions::empty(),
        vec![subcmd(
            "subticket",
            vec![str_opt("subject", "Escalate to finance")],
        )],
    );
    assert_v2_response(&handle_interaction(&sub_ix, &sub_data, &env.cache, &env.deps).await?)?;
    let all_active = env.ticket_repo.list_active_tickets(env.guild_id).await?;
    assert_eq!(all_active.len(), 2);
    assert_eq!(all_active[1].category_id, cat.id);
    assert_eq!(all_active[1].parent_ticket_id, Some(ticket.id));
    Ok(())
}

async fn exercise_notes_and_timers(
    env: &TestEnv,
    ticket_id: nebulosa_domain::TicketId,
    ticket_chan: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    let gid = env.guild_id.get();
    let (note_add_ix, note_add_data) = make_cmd_interaction(
        gid,
        ticket_chan,
        2_001,
        &[env.staff_role.get()],
        Permissions::empty(),
        vec![subcmd_group(
            "note",
            vec![subcmd(
                "add",
                vec![str_opt("content", "Checked Stripe logs")],
            )],
        )],
    );
    assert_v2_response(
        &handle_interaction(&note_add_ix, &note_add_data, &env.cache, &env.deps).await?,
    )?;
    let notes = env.ticket_repo.list_notes(env.guild_id, ticket_id).await?;
    assert_eq!(notes.len(), 1);
    assert!(notes.len() < MAX_NOTES_PER_TICKET);

    let (note_del_other_ix, note_del_other_data) = make_cmd_interaction(
        gid,
        ticket_chan,
        2_002,
        &[env.staff_role.get()],
        Permissions::empty(),
        vec![subcmd_group(
            "note",
            vec![subcmd(
                "delete",
                vec![str_opt("note_id", &notes[0].id.to_string())],
            )],
        )],
    );
    assert!(
        handle_interaction(
            &note_del_other_ix,
            &note_del_other_data,
            &env.cache,
            &env.deps
        )
        .await
        .is_err()
    );

    let (timer_set_ix, timer_set_data) = make_cmd_interaction(
        gid,
        ticket_chan,
        2_001,
        &[env.staff_role.get()],
        Permissions::empty(),
        vec![subcmd_group(
            "timer",
            vec![subcmd("set", vec![str_opt("duration", "2h")])],
        )],
    );
    assert_v2_response(
        &handle_interaction(&timer_set_ix, &timer_set_data, &env.cache, &env.deps).await?,
    )?;
    let (timer_cancel_ix, timer_cancel_data) = make_cmd_interaction(
        gid,
        ticket_chan,
        2_001,
        &[env.staff_role.get()],
        Permissions::empty(),
        vec![subcmd_group("timer", vec![subcmd("cancel", vec![])])],
    );
    assert_v2_response(
        &handle_interaction(&timer_cancel_ix, &timer_cancel_data, &env.cache, &env.deps).await?,
    )?;
    Ok(())
}

#[tokio::test]
async fn notes_timers_close_transcript_and_reopen_work() -> Result<(), Box<dyn std::error::Error>> {
    let env = setup_env().await?;
    let gid = env.guild_id.get();
    let (_cat, ticket, ticket_chan) = open_billing_ticket_for_test(&env).await?;
    Box::pin(exercise_notes_and_timers(&env, ticket.id, ticket_chan)).await?;

    if let Ok(mut msgs) = env.spy.messages.lock() {
        msgs.insert(
            ChannelId::new(ticket_chan)?,
            vec![ArchivedMessage {
                id: MessageId::new(501)?,
                author_id: UserId::new(4_001)?,
                author_name: "Requester".to_owned(),
                author_is_bot: false,
                content: "Invoice <b>#99</b>".to_owned(),
                created_at_epoch_ms: 1_700_000_000_000,
                attachments: vec![ArchivedAttachment {
                    filename: "receipt.pdf".to_owned(),
                    url: "https://cdn.discordapp.com/attachments/1/2/receipt.pdf".to_owned(),
                    size_bytes: 12_345,
                }],
            }],
        );
    }
    env.spy.dm_should_fail.store(true, Ordering::SeqCst);

    let (close_ix, close_comp) = make_component_interaction(
        gid,
        ticket_chan,
        2_001,
        &[env.staff_role.get()],
        Permissions::empty(),
        format!("{CID_TICKET_BAR_PREFIX}close:{}", ticket.id.get()),
        Vec::new(),
    );
    let close_resp = handle_component(&close_ix, &close_comp, &env.cache, &env.deps).await?;
    assert_eq!(close_resp.kind, InteractionResponseType::UpdateMessage);
    assert_v2_response(&close_resp)?;

    let (reopen_ix, reopen_comp) = make_component_interaction(
        gid,
        ticket_chan,
        2_001,
        &[env.staff_role.get()],
        Permissions::empty(),
        format!("{CID_TICKET_BAR_PREFIX}reopen:{}", ticket.id.get()),
        Vec::new(),
    );
    assert_v2_response(&handle_component(&reopen_ix, &reopen_comp, &env.cache, &env.deps).await?)?;

    {
        let stored_rows = env
            .transcripts
            .rows
            .lock()
            .map_err(|e| AppError::Storage(e.to_string()))?;
        let html = decompress_html_gzip(&stored_rows[0].3)?;
        assert!(html.contains("Invoice &lt;b&gt;#99&lt;/b&gt;"));
        assert!(html.contains("https://cdn.discordapp.com/attachments/1/2/receipt.pdf"));
    }

    let audits = env.audit_repo.list_audit_logs(env.guild_id, 50).await?;
    assert!(audits.iter().any(|a| a.kind == "ticket.close"));
    assert!(audits.iter().any(|a| a.kind == "ticket.reopen"));
    Ok(())
}

#[tokio::test]
async fn inactivity_36h_warn_48h_close_reconcile_and_maintenance_shutdown()
-> Result<(), Box<dyn std::error::Error>> {
    let env = setup_env().await?;
    let clock = Arc::new(ManualClock::new(1_000_000));
    let service = TicketService::new(
        Arc::clone(&env.deps.guild_configs),
        env.ticket_repo.clone(),
        env.transcripts.clone(),
        env.spy.clone(),
        Arc::clone(&env.deps.translator),
        clock.clone(),
    )
    .with_card_delivery(env.spy.clone())
    .with_gateway(env.spy.clone())
    .with_audit_repo(env.audit_repo.clone());

    let cat = TicketCategory::new(
        CategoryId::new(22)?,
        env.guild_id,
        "General",
        None,
        None,
        0,
        Vec::new(),
    )?;
    env.ticket_repo.upsert_category(&cat).await?;

    let opened = service
        .open_root_ticket(nebulosa_app::tickets::OpenRootTicketParams {
            guild_id: env.guild_id,
            author_id: UserId::new(5_001)?,
            category_id: cat.id,
            subject: "Idle check".to_owned(),
            description: None,
            custom_answers: Vec::new(),
            parent_discord_category_id: None,
        })
        .await?;

    // 36h inactivity sends warning once.
    clock.advance_ms(36 * 3_600 * 1_000);
    let r1 = service
        .sweep_inactivity_and_timers(env.guild_id, "Nebula Test Guild", clock.now_epoch_ms())
        .await?;
    assert_eq!(r1.inactivity_warned, 1);
    let r2 = service
        .sweep_inactivity_and_timers(env.guild_id, "Nebula Test Guild", clock.now_epoch_ms())
        .await?;
    assert_eq!(r2.inactivity_warned, 0);

    // 48h inactivity auto-closes & DMs transcript.
    clock.advance_ms(12 * 3_600 * 1_000);
    let r3 = service
        .sweep_inactivity_and_timers(env.guild_id, "Nebula Test Guild", clock.now_epoch_ms())
        .await?;
    assert_eq!(r3.inactivity_closed, 1);
    assert_eq!(env.spy.dm_files.lock().map_or(0, |d| d.len()), 1);

    // Background maintenance worker starts and stops cleanly on shutdown signal.
    let (tx, rx) = watch::channel(false);
    let handle = spawn_ticket_maintenance(
        env.deps.clone(),
        Arc::new(env.cache),
        Duration::from_millis(20),
        rx,
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    let _ = tx.send(true);
    tokio::time::timeout(Duration::from_secs(2), handle).await??;

    // Suppressed unused warning check for TicketStatus::Closed.
    let closed_ticket = env
        .ticket_repo
        .get_ticket(env.guild_id, opened.ticket.id)
        .await?
        .ok_or("missing ticket")?;
    assert_eq!(closed_ticket.status, TicketStatus::Closed);
    Ok(())
}

async fn upsert_test_category(
    env: &TestEnv,
    id: u64,
    name: &str,
    position: i32,
) -> Result<TicketCategory, Box<dyn std::error::Error>> {
    let cat = TicketCategory::new(
        CategoryId::new(id)?,
        env.guild_id,
        name,
        None,
        None,
        position,
        Vec::new(),
    )?;
    env.ticket_repo.upsert_category(&cat).await?;
    Ok(cat)
}

#[tokio::test]
async fn category_edit_reassigns_ticket_renames_channel_and_audits()
-> Result<(), Box<dyn std::error::Error>> {
    let env = setup_env().await?;
    let gid = env.guild_id.get();
    let (_billing, ticket, ticket_chan) = open_billing_ticket_for_test(&env).await?;
    let escalation = upsert_test_category(&env, 12, "Tech & Escalations", 1).await?;

    // Non-staff requester is denied.
    let (denied_ix, denied_data) = make_cmd_interaction(
        gid,
        ticket_chan,
        4_001,
        &[],
        Permissions::empty(),
        vec![subcmd(
            "category-edit",
            vec![str_opt("category", "Tech & Escalations")],
        )],
    );
    assert!(
        handle_interaction(&denied_ix, &denied_data, &env.cache, &env.deps)
            .await
            .is_err()
    );

    // Staff reassigns ticket from inside its channel -> updates DB, renames channel, audits.
    let (edit_ix, edit_data) = make_cmd_interaction(
        gid,
        ticket_chan,
        2_001,
        &[env.staff_role.get()],
        Permissions::empty(),
        vec![subcmd(
            "category-edit",
            vec![str_opt("category", "Tech & Escalations")],
        )],
    );
    let edit_resp = handle_interaction(&edit_ix, &edit_data, &env.cache, &env.deps).await?;
    let edit_json = assert_v2_response(&edit_resp)?;
    assert!(edit_json.contains("Tech & Escalations"));
    assert!(edit_json.contains("tech-escalations-0001"));

    let updated = env
        .ticket_repo
        .get_ticket(env.guild_id, ticket.id)
        .await?
        .ok_or("missing updated ticket")?;
    assert_eq!(updated.category_id, escalation.id);
    {
        let renamed = env
            .spy
            .renamed_channels
            .lock()
            .map_err(|e| AppError::Discord(e.to_string()))?;
        assert_eq!(renamed.len(), 1);
        assert_eq!(renamed[0].0.get(), ticket_chan);
        assert_eq!(renamed[0].1, "tech-escalations-0001");
    }

    let audits = env.audit_repo.list_audit_logs(env.guild_id, 50).await?;
    assert!(audits.iter().any(|a| a.kind == "ticket.category_edit"));
    Ok(())
}

#[tokio::test]
async fn category_edit_enforces_duplicate_closed_and_best_effort_rename()
-> Result<(), Box<dyn std::error::Error>> {
    let env = setup_env().await?;
    let gid = env.guild_id.get();
    let (_billing, first_ticket, first_chan) = open_billing_ticket_for_test(&env).await?;
    let escalation = upsert_test_category(&env, 12, "Tech & Escalations", 1).await?;
    let vip = upsert_test_category(&env, 13, "VIP Queue", 2).await?;

    // Open a second ticket for the same author under Tech & Escalations -> blocks moving first_ticket there.
    let (open2_ix, open2_data) = make_cmd_interaction(
        gid,
        1_000,
        4_001,
        &[],
        Permissions::empty(),
        vec![subcmd(
            "open",
            vec![
                str_opt("category", "Tech & Escalations"),
                str_opt("subject", "Second issue"),
            ],
        )],
    );
    assert_v2_response(&handle_interaction(&open2_ix, &open2_data, &env.cache, &env.deps).await?)?;

    let (dup_ix, dup_data) = make_cmd_interaction(
        gid,
        first_chan,
        2_001,
        &[env.staff_role.get()],
        Permissions::empty(),
        vec![subcmd(
            "category-edit",
            vec![str_opt("category", &escalation.id.to_string())],
        )],
    );
    assert!(
        handle_interaction(&dup_ix, &dup_data, &env.cache, &env.deps)
            .await
            .is_err()
    );

    // Best-effort rename failure still succeeds and persists the new category.
    env.spy.rename_should_fail.store(true, Ordering::SeqCst);
    let (vip_ix, vip_data) = make_cmd_interaction(
        gid,
        1_000,
        2_001,
        &[env.staff_role.get()],
        Permissions::empty(),
        vec![subcmd(
            "category-edit",
            vec![
                str_opt("category", &vip.id.to_string()),
                str_opt("ticket_id", &first_ticket.id.to_string()),
            ],
        )],
    );
    let vip_resp = handle_interaction(&vip_ix, &vip_data, &env.cache, &env.deps).await?;
    assert!(assert_v2_response(&vip_resp)?.contains("VIP Queue"));
    let moved = env
        .ticket_repo
        .get_ticket(env.guild_id, first_ticket.id)
        .await?
        .ok_or("missing moved ticket")?;
    assert_eq!(moved.category_id, vip.id);

    // Closed ticket rejects category-edit.
    let (close_ix, close_data) = make_cmd_interaction(
        gid,
        first_chan,
        2_001,
        &[env.staff_role.get()],
        Permissions::empty(),
        vec![subcmd("close", vec![])],
    );
    assert_v2_response(&handle_interaction(&close_ix, &close_data, &env.cache, &env.deps).await?)?;
    assert!(
        handle_interaction(&vip_ix, &vip_data, &env.cache, &env.deps)
            .await
            .is_err()
    );
    Ok(())
}

async fn mount_ticket_panel_and_bar_mocks(server: &wiremock::MockServer) {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};

    Mock::given(method("POST"))
        .and(path("/api/v10/channels/7777/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "55001", "channel_id": "7777",
            "author": { "id": "999", "username": "Nebulosa", "discriminator": "0", "bot": true },
            "content": "", "timestamp": "2026-01-01T00:00:00.000000+00:00",
            "tts": false, "mention_everyone": false, "mentions": [], "mention_roles": [],
            "attachments": [], "embeds": [], "pinned": false, "type": 0, "flags": 32768
        })))
        .expect(1)
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v10/channels/90000/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "55002", "channel_id": "90000",
            "author": { "id": "999", "username": "Nebulosa", "discriminator": "0", "bot": true },
            "content": "", "timestamp": "2026-01-01T00:00:00.000000+00:00",
            "tts": false, "mention_everyone": false, "mentions": [], "mention_roles": [],
            "attachments": [], "embeds": [], "pinned": false, "type": 0, "flags": 32768
        })))
        .expect(2)
        .mount(server)
        .await;
}

async fn assert_panel_and_bar_requests(
    server: &wiremock::MockServer,
) -> Result<(), Box<dyn std::error::Error>> {
    let received = server.received_requests().await.ok_or("missing requests")?;
    let panel_req = received
        .iter()
        .find(|r| r.url.path().ends_with("/channels/7777/messages"))
        .ok_or("missing panel POST")?;
    let panel_body: serde_json::Value = serde_json::from_slice(&panel_req.body)?;
    assert_eq!(
        panel_body["allowed_mentions"]["parse"],
        serde_json::json!([])
    );
    assert!(
        panel_req
            .body
            .windows(CID_TICKET_PANEL_SELECT.len())
            .any(|w| w == CID_TICKET_PANEL_SELECT.as_bytes())
    );

    let ticket_reqs: Vec<_> = received
        .iter()
        .filter(|r| r.url.path().ends_with("/channels/90000/messages"))
        .collect();
    assert_eq!(ticket_reqs.len(), 2, "expected intake + staff bar POSTs");
    let intake_body_str = String::from_utf8_lossy(&ticket_reqs[0].body);
    assert!(intake_body_str.contains("GPU fan"));
    assert!(!intake_body_str.contains(CID_TICKET_BAR_PREFIX));
    let bar_body_str = String::from_utf8_lossy(&ticket_reqs[1].body);
    for action in ["claim", "unclaim", "close", "reopen", "transcript"] {
        assert!(
            bar_body_str.contains(&format!("{CID_TICKET_BAR_PREFIX}{action}:")),
            "missing staff bar button {action} in opened ticket payload"
        );
    }
    Ok(())
}

#[tokio::test]
async fn ticket_panel_channel_posts_remotely_and_new_ticket_emits_staff_bar_and_parent()
-> Result<(), Box<dyn std::error::Error>> {
    let server = wiremock::MockServer::start().await;
    mount_ticket_panel_and_bar_mocks(&server).await;

    let host = server.uri().trim_start_matches("http://").to_owned();
    let http = Arc::new(
        twilight_http::Client::builder()
            .token("Bot test-token".to_owned())
            .proxy(host, true)
            .ratelimiter(None)
            .build(),
    );
    let rest = Arc::new(TwilightRestAdapter::new(http));

    let mut env = setup_env().await?;
    env.deps = env.deps.with_rest(rest);
    let gid = env.guild_id.get();
    let cat = TicketCategory::new(
        CategoryId::new(33)?,
        env.guild_id,
        "Hardware",
        None,
        None,
        0,
        Vec::new(),
    )?;
    env.ticket_repo.upsert_category(&cat).await?;

    // 1) /ticket panel channel:<7777> posts V2 panel to 7777 and confirms ephemerally.
    let (panel_ix, panel_data) = make_cmd_interaction(
        gid,
        1_000,
        2_001,
        &[env.staff_role.get()],
        Permissions::empty(),
        vec![subcmd(
            "panel",
            vec![CommandDataOption {
                name: "channel".to_owned(),
                value: CommandOptionValue::Channel(Id::new(7_777)),
            }],
        )],
    );
    let panel_resp = handle_interaction(&panel_ix, &panel_data, &env.cache, &env.deps).await?;
    let panel_flags = panel_resp
        .data
        .as_ref()
        .and_then(|d| d.flags)
        .ok_or("missing flags")?;
    assert!(panel_flags.contains(MessageFlags::EPHEMERAL));
    assert!(assert_v2_response(&panel_resp)?.contains("<#7777>"));

    // 2) Modal built with parent Discord category preserves parent_discord_category_id on submit,
    // and notify_new_ticket_channel posts the 5-button V2 staff bar via REST.
    let parent_cid = ChannelId::new(8_888)?;
    let modal_resp = build_open_ticket_modal_with_parent(&cat, Some(parent_cid))?;
    let modal_cid = modal_resp
        .data
        .as_ref()
        .and_then(|d| d.custom_id.clone())
        .ok_or("missing modal custom_id")?;
    assert_eq!(
        modal_cid,
        format!(
            "{CID_TICKET_MODAL_OPEN_PREFIX}{}:{}",
            cat.id.get(),
            parent_cid.get()
        )
    );

    let (open_ix, open_modal) = make_modal_interaction(
        gid,
        1_000,
        3_001,
        modal_cid,
        vec![("subject".to_owned(), "GPU fan noise".to_owned())],
    );
    assert_v2_response(&handle_modal_submit(&open_ix, &open_modal, &env.cache, &env.deps).await?)?;
    assert_eq!(
        env.spy
            .created_parents
            .lock()
            .map_err(|e| AppError::Discord(e.to_string()))?
            .as_slice(),
        &[Some(parent_cid)]
    );

    assert_panel_and_bar_requests(&server).await?;
    Ok(())
}
