//! Multi-shard Twilight 0.18 Gateway runner, minimal cache, and clean command sync.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use nebulosa_app::greetings::GreetingQueue;
use nebulosa_app::{ClockPort as _, SystemClock};
use nebulosa_domain::{ChannelId, GuildId, UserId};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::JoinSet;
use twilight_cache_inmemory::{DefaultInMemoryCache, ResourceType};
use twilight_gateway::queue::InMemoryQueue;
use twilight_gateway::{
    CloseFrame, ConfigBuilder, Event, EventTypeFlags, Intents, Shard, StreamExt as _,
};
use twilight_http::Client as HttpClient;
use twilight_model::application::command::Command;
use twilight_model::gateway::payload::incoming::GuildDelete;
use twilight_model::id::Id;
use twilight_model::id::marker::{ApplicationMarker, GuildMarker};

use crate::audit_pipeline::{
    BanAuditEvent, ChannelAuditEvent, MessageAuditEvent, RoleAuditEvent, VoiceStateTracker,
    VoiceTransition, handle_ban_audit_event, handle_channel_audit_event,
    handle_message_audit_event, handle_role_audit_event, record_voice_transition_audit,
};
use crate::commands::greeting::{
    MemberGreetingEvent, build_greeting_service, dispatch_member_greeting,
};
use crate::commands::{dispatch_interaction, economy, moderation, registered_commands, ticket};
use crate::components::no_allowed_mentions;
use crate::error::build_ephemeral_error_response;
use crate::{BotDependencies, DiscordError, DiscordRuntimeConfig, TwilightRestAdapter};

const SHARD_CLOSE_DRAIN_TIMEOUT: Duration = Duration::from_secs(3);
const INFLIGHT_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
const BACKGROUND_SWEEP_INTERVAL: Duration = Duration::from_mins(1);
const MAX_CONCURRENT_CRITICAL_EVENTS: usize = 128;
const MAX_CONCURRENT_AUDIT_EVENTS: usize = 64;

/// Minimal gateway intents required by Nebulosa across core, welcome, moderation,
/// tickets, XP, and voice audit modules.
#[must_use]
pub const fn required_intents() -> Intents {
    Intents::GUILDS
        .union(Intents::GUILD_MEMBERS)
        .union(Intents::GUILD_MODERATION)
        .union(Intents::GUILD_MESSAGES)
        .union(Intents::GUILD_VOICE_STATES)
}

/// Pre-parse event mask skipping unused gateway payloads before full JSON deserialization.
#[must_use]
pub const fn wanted_event_flags() -> EventTypeFlags {
    EventTypeFlags::READY
        .union(EventTypeFlags::GUILD_CREATE)
        .union(EventTypeFlags::GUILD_UPDATE)
        .union(EventTypeFlags::GUILD_DELETE)
        .union(EventTypeFlags::BAN_ADD)
        .union(EventTypeFlags::BAN_REMOVE)
        .union(EventTypeFlags::ROLE_CREATE)
        .union(EventTypeFlags::ROLE_UPDATE)
        .union(EventTypeFlags::ROLE_DELETE)
        .union(EventTypeFlags::CHANNEL_CREATE)
        .union(EventTypeFlags::CHANNEL_UPDATE)
        .union(EventTypeFlags::CHANNEL_DELETE)
        .union(EventTypeFlags::MEMBER_ADD)
        .union(EventTypeFlags::MEMBER_UPDATE)
        .union(EventTypeFlags::MEMBER_REMOVE)
        .union(EventTypeFlags::MEMBER_CHUNK)
        .union(EventTypeFlags::INTERACTION_CREATE)
        .union(EventTypeFlags::MESSAGE_CREATE)
        .union(EventTypeFlags::MESSAGE_UPDATE)
        .union(EventTypeFlags::MESSAGE_DELETE)
        .union(EventTypeFlags::MESSAGE_DELETE_BULK)
        .union(EventTypeFlags::VOICE_STATE_UPDATE)
        .union(EventTypeFlags::USER_UPDATE)
}

/// Builds a memory-bounded [`DefaultInMemoryCache`] with only required Discord resources
/// (`GUILD | CHANNEL | ROLE | MEMBER | USER_CURRENT | VOICE_STATE`) and zero message caching.
#[must_use]
pub fn default_cache() -> DefaultInMemoryCache {
    DefaultInMemoryCache::builder()
        .resource_types(
            ResourceType::GUILD
                | ResourceType::CHANNEL
                | ResourceType::ROLE
                | ResourceType::MEMBER
                | ResourceType::USER_CURRENT
                | ResourceType::VOICE_STATE,
        )
        .message_cache_size(0)
        .build()
}

/// Atomically syncs the clean slash command tree via `twilight-interactions`:
/// uses `set_guild_commands` when `dev_guild_id` is configured, else `set_global_commands`.
///
/// # Errors
///
/// Returns [`DiscordError::Http`] if Discord rejects the command registration request.
pub async fn sync_command_tree(
    http: &HttpClient,
    application_id: Id<ApplicationMarker>,
    dev_guild_id: Option<Id<GuildMarker>>,
    commands: &[Command],
) -> Result<(), DiscordError> {
    let client = http.interaction(application_id);
    match dev_guild_id {
        Some(guild_id) => client.set_guild_commands(guild_id, commands).await,
        None => client.set_global_commands(commands).await,
    }
    .map_err(|err| DiscordError::Http(err.to_string()))?;
    Ok(())
}

/// Clears any legacy guild-scoped slash commands across `guild_ids` by submitting an empty
/// command list to `PUT /applications/{app_id}/guilds/{guild_id}/commands`.
///
/// Used when running with global commands (`dev_guild_id == None`) so stale per-guild
/// commands from earlier bot versions do not shadow or duplicate the clean global tree.
///
/// # Errors
///
/// Returns [`DiscordError::Http`] if Discord rejects the guild command overwrite.
pub async fn clear_guild_commands(
    http: &HttpClient,
    application_id: Id<ApplicationMarker>,
    guild_ids: &[Id<GuildMarker>],
) -> Result<usize, DiscordError> {
    let client = http.interaction(application_id);
    let mut cleared = 0usize;
    for &guild_id in guild_ids {
        client
            .set_guild_commands(guild_id, &[])
            .await
            .map_err(|err| DiscordError::Http(err.to_string()))?;
        cleared += 1;
    }
    Ok(cleared)
}

struct InFlightGuard {
    counter: Arc<AtomicUsize>,
    notify: Arc<Notify>,
    _permit: OwnedSemaphorePermit,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if self.counter.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.notify.notify_waiters();
        }
    }
}

/// Clears tracked voice state entries when a guild is removed or becomes unavailable.
pub async fn handle_guild_delete(ev: &GuildDelete, tracker: &VoiceStateTracker) {
    if let Ok(guild_id) = GuildId::new(ev.id.get()) {
        tracker.clear_guild(guild_id).await;
    }
}

/// Production multi-shard Discord bot runtime managing Gateway shards, minimal cache,
/// REST client, and clean command synchronization.
#[derive(Clone)]
pub struct DiscordBot {
    config: DiscordRuntimeConfig,
    deps: BotDependencies,
    http: Arc<HttpClient>,
    cache: Arc<DefaultInMemoryCache>,
    voice_tracker: Arc<VoiceStateTracker>,
    greeting_queue: Option<GreetingQueue>,
    purged_legacy_guild_commands: Arc<AtomicBool>,
    critical_permits: Arc<Semaphore>,
    audit_permits: Arc<Semaphore>,
    in_flight_tasks: Arc<AtomicUsize>,
    in_flight_notify: Arc<Notify>,
    dropped_critical_events: Arc<AtomicU64>,
    dropped_audit_events: Arc<AtomicU64>,
}

impl fmt::Debug for DiscordBot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiscordBot")
            .field("config", &self.config)
            .field("deps", &self.deps)
            .finish_non_exhaustive()
    }
}

impl DiscordBot {
    /// Creates a new [`DiscordBot`] facade from `config` and `deps`, binding default
    /// [`TwilightRestAdapter`] ports when not explicitly injected by tests.
    #[must_use]
    pub fn new(config: DiscordRuntimeConfig, mut deps: BotDependencies) -> Self {
        let http = Arc::new(
            HttpClient::builder()
                .token(config.token.clone())
                .default_allowed_mentions(no_allowed_mentions())
                .build(),
        );
        let rest = Arc::new(TwilightRestAdapter::new(Arc::clone(&http)));
        if let Ok(bot_uid) = UserId::new(config.application_id.get()) {
            rest.set_bot_user_id(bot_uid);
        }
        if deps.gateway.is_none() {
            deps.gateway = Some(Arc::clone(&rest) as Arc<dyn nebulosa_app::DiscordGatewayPort>);
        }
        if deps.card_delivery.is_none() {
            deps.card_delivery = Some(Arc::clone(&rest) as Arc<dyn nebulosa_app::CardDeliveryPort>);
        }
        if deps.channel_admin.is_none() {
            deps.channel_admin =
                Some(Arc::clone(&rest) as Arc<dyn nebulosa_app::TicketChannelPort>);
        }
        if deps.rest.is_none() {
            deps.rest = Some(rest);
        }
        Self {
            config,
            deps,
            http,
            cache: Arc::new(default_cache()),
            voice_tracker: Arc::new(VoiceStateTracker::new()),
            greeting_queue: None,
            purged_legacy_guild_commands: Arc::new(AtomicBool::new(false)),
            critical_permits: Arc::new(Semaphore::new(MAX_CONCURRENT_CRITICAL_EVENTS)),
            audit_permits: Arc::new(Semaphore::new(MAX_CONCURRENT_AUDIT_EVENTS)),
            in_flight_tasks: Arc::new(AtomicUsize::new(0)),
            in_flight_notify: Arc::new(Notify::new()),
            dropped_critical_events: Arc::new(AtomicU64::new(0)),
            dropped_audit_events: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Returns a reference to the shared Twilight HTTP client.
    #[must_use]
    pub fn http(&self) -> &Arc<HttpClient> {
        &self.http
    }

    /// Returns a reference to the minimal in-memory Discord cache.
    #[must_use]
    pub fn cache(&self) -> &Arc<DefaultInMemoryCache> {
        &self.cache
    }

    /// Syncs commands, opens recommended Gateway shards via `twilight_gateway`, and runs
    /// the event loop until `shutdown` receives `true`.
    ///
    /// # Errors
    ///
    /// Returns [`DiscordError`] if command sync or Gateway initialization fails.
    pub async fn run(mut self, shutdown: watch::Receiver<bool>) -> Result<(), DiscordError> {
        let app_id = Id::new(self.config.application_id.get());
        let dev_gid = self.config.dev_guild_id.map(|g| Id::new(g.get()));
        let commands = registered_commands();

        sync_command_tree(&self.http, app_id, dev_gid, &commands).await?;
        tracing::info!(
            command_count = commands.len(),
            scope = if dev_gid.is_some() { "guild" } else { "global" },
            "synced clean Discord slash command tree"
        );

        let greeting_svc = Arc::new(build_greeting_service(&self.deps));
        self.greeting_queue = Some(GreetingQueue::spawn_default(greeting_svc)?);
        let expiry_handle = moderation::spawn_expiry_reaper(
            self.deps.clone(),
            BACKGROUND_SWEEP_INTERVAL,
            shutdown.clone(),
        );
        let ticket_maint_handle = ticket::spawn_ticket_maintenance(
            self.deps.clone(),
            Arc::clone(&self.cache),
            BACKGROUND_SWEEP_INTERVAL,
            shutdown.clone(),
        );

        let gw_info = self
            .http
            .gateway()
            .authed()
            .await
            .map_err(|err| DiscordError::Gateway(err.to_string()))?
            .model()
            .await
            .map_err(|err| DiscordError::Gateway(err.to_string()))?;

        let shard_total = gw_info.shards.max(1);
        let queue = InMemoryQueue::default();
        queue.update(
            gw_info.session_start_limit.max_concurrency,
            gw_info.session_start_limit.remaining,
            Duration::from_millis(gw_info.session_start_limit.reset_after),
            gw_info.session_start_limit.total,
        );

        let base_config = ConfigBuilder::new(self.config.token.clone(), required_intents())
            .queue(queue)
            .build();
        let shards: Vec<Shard<InMemoryQueue>> = twilight_gateway::bucket(0, 1, shard_total)
            .map(|shard_id| Shard::with_config(shard_id, base_config.clone()))
            .collect();

        let mut join_set = JoinSet::new();
        for shard in shards {
            let bot = self.clone();
            let shard_shutdown = shutdown.clone();
            join_set.spawn(run_shard_loop(
                shard,
                bot,
                app_id,
                shard_total,
                shard_shutdown,
            ));
        }

        while let Some(res) = join_set.join_next().await {
            if let Err(err) = res {
                tracing::warn!(error = %err, "shard task exited with join error");
            }
        }
        wait_for_in_flight_drain(
            &self.in_flight_tasks,
            &self.in_flight_notify,
            INFLIGHT_DRAIN_TIMEOUT,
        )
        .await;
        drop(self.greeting_queue.take());
        let _ = expiry_handle.await;
        let _ = ticket_maint_handle.await;
        Ok(())
    }
}

fn spawn_bounded<F>(bot: &DiscordBot, is_critical: bool, label: &'static str, fut: F) -> bool
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let (semaphore, dropped_counter) = if is_critical {
        (&bot.critical_permits, &bot.dropped_critical_events)
    } else {
        (&bot.audit_permits, &bot.dropped_audit_events)
    };
    let Ok(permit) = Arc::clone(semaphore).try_acquire_owned() else {
        let dropped = dropped_counter.fetch_add(1, Ordering::Relaxed) + 1;
        if dropped <= 10 || dropped.is_multiple_of(50) {
            tracing::warn!(
                event = label,
                critical = is_critical,
                dropped_total = dropped,
                "gateway event dropped: concurrency limit saturated"
            );
        }
        return false;
    };

    bot.in_flight_tasks.fetch_add(1, Ordering::AcqRel);
    let guard = InFlightGuard {
        counter: Arc::clone(&bot.in_flight_tasks),
        notify: Arc::clone(&bot.in_flight_notify),
        _permit: permit,
    };
    tokio::spawn(async move {
        let _guard = guard;
        fut.await;
    });
    true
}

async fn wait_for_in_flight_drain(counter: &AtomicUsize, notify: &Notify, timeout: Duration) {
    let _ = tokio::time::timeout(timeout, async {
        loop {
            let notified = notify.notified();
            if counter.load(Ordering::Acquire) == 0 {
                break;
            }
            notified.await;
        }
    })
    .await;
    let remaining = counter.load(Ordering::Acquire);
    if remaining > 0 {
        tracing::warn!(
            remaining,
            "gateway shutdown timed out with in-flight event tasks remaining"
        );
    }
}

async fn run_shard_loop(
    mut shard: Shard<InMemoryQueue>,
    bot: DiscordBot,
    app_id: Id<ApplicationMarker>,
    shard_total: u32,
    mut shutdown: watch::Receiver<bool>,
) {
    let shard_id = shard.id();
    let wanted = wanted_event_flags();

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
            item = shard.next_event(wanted) => {
                match item {
                    Some(Ok(event)) => {
                        bot.cache.update(&event);
                        handle_gateway_event(event, &bot, app_id, shard_total, shard_id.number()).await;
                    }
                    Some(Err(err)) => {
                        tracing::warn!(shard = shard_id.number(), error = %err, "gateway shard receive error");
                    }
                    None => {
                        tracing::info!(shard = shard_id.number(), "gateway shard stream ended");
                        return;
                    }
                }
            }
        }
    }

    shard.close(CloseFrame::NORMAL);
    let _ = tokio::time::timeout(SHARD_CLOSE_DRAIN_TIMEOUT, async {
        while let Some(item) = shard.next_event(wanted).await {
            if matches!(item, Ok(Event::GatewayClose(_))) {
                break;
            }
        }
    })
    .await;
    tracing::info!(shard = shard_id.number(), "gateway shard shut down cleanly");
}

async fn handle_gateway_event(
    event: Event,
    bot: &DiscordBot,
    app_id: Id<ApplicationMarker>,
    shard_total: u32,
    shard_number: u32,
) {
    match event {
        Event::Ready(ready) => {
            if let Some(rest) = &bot.deps.rest
                && let Ok(bot_uid) = UserId::new(ready.user.id.get())
            {
                rest.set_bot_user_id(bot_uid);
            }
            tracing::info!(
                shard = shard_number,
                shards = shard_total,
                user = %ready.user.name,
                guilds = ready.guilds.len(),
                "Discord shard ready"
            );
            spawn_legacy_guild_command_cleanup(bot, app_id, &ready);
        }
        Event::GuildDelete(ev) => {
            // Update in-memory voice tracker inline so shard order is preserved
            // against subsequent VoiceStateUpdate events.
            handle_guild_delete(&ev, &bot.voice_tracker).await;
        }
        Event::InteractionCreate(ix) => {
            spawn_interaction_handler(bot, app_id, shard_total, ix);
        }
        Event::MemberAdd(ev) => {
            let bot_clone = bot.clone();
            let _ = spawn_bounded(bot, true, "member_add", async move {
                if let Err(err) = dispatch_member_greeting(
                    MemberGreetingEvent::Add(&ev),
                    &bot_clone.cache,
                    &bot_clone.deps,
                    bot_clone.greeting_queue.as_ref(),
                )
                .await
                {
                    tracing::warn!(error = %err, "welcome greeting dispatch failed");
                }
            });
        }
        Event::MemberRemove(ev) => {
            let bot_clone = bot.clone();
            let _ = spawn_bounded(bot, true, "member_remove", async move {
                if let Err(err) = dispatch_member_greeting(
                    MemberGreetingEvent::Remove(&ev),
                    &bot_clone.cache,
                    &bot_clone.deps,
                    bot_clone.greeting_queue.as_ref(),
                )
                .await
                {
                    tracing::warn!(error = %err, "goodbye greeting dispatch failed");
                }
            });
        }
        Event::MessageCreate(msg) => {
            if msg.guild_id.is_some() && !msg.author.bot {
                spawn_message_create_handler(bot, msg);
            }
        }
        Event::VoiceStateUpdate(ev) => {
            if let Some(tw_guild_id) = ev.guild_id
                && let (Ok(guild_id), Ok(user_id)) = (
                    GuildId::new(tw_guild_id.get()),
                    UserId::new(ev.user_id.get()),
                )
            {
                let new_channel = ev.channel_id.and_then(|id| ChannelId::new(id.get()).ok());
                // Apply tracker update inline in shard order before spawning optional audit delivery.
                let transition = bot
                    .voice_tracker
                    .apply_update(guild_id, user_id, new_channel)
                    .await;
                if !matches!(transition, VoiceTransition::Unchanged) {
                    let deps = bot.deps.clone();
                    let _ = spawn_bounded(bot, false, "voice_state_audit", async move {
                        if let Err(err) =
                            record_voice_transition_audit(guild_id, user_id, transition, &deps)
                                .await
                        {
                            tracing::warn!(error = %err, "voice state audit handler failed");
                        }
                    });
                }
            }
        }
        other => spawn_audit_gateway_event(other, bot),
    }
}

fn spawn_interaction_handler(
    bot: &DiscordBot,
    app_id: Id<ApplicationMarker>,
    shard_total: u32,
    ix: Box<twilight_model::gateway::payload::incoming::InteractionCreate>,
) {
    let bot_clone = bot.clone();
    let ix_id = ix.0.id;
    let ix_token = ix.0.token.clone();
    let admitted = spawn_bounded(bot, true, "interaction_create", async move {
        let interaction = ix.0;
        let ix_id = interaction.id;
        let ix_token = interaction.token.clone();
        let response = dispatch_interaction(
            &interaction,
            &bot_clone.cache,
            &bot_clone.deps,
            bot_clone.config.default_locale,
            shard_total,
        )
        .await;

        if let Err(err) = bot_clone
            .http
            .interaction(app_id)
            .create_response(ix_id, &ix_token, &response)
            .await
        {
            tracing::error!(error = %err, interaction_id = %ix_id, "failed sending interaction response");
        }
    });
    if !admitted {
        let http = Arc::clone(&bot.http);
        let busy_response = build_ephemeral_error_response(
            &DiscordError::Validation(
                "Nebulosa is temporarily busy. Please retry in a moment.".to_owned(),
            ),
            bot.config.default_locale,
            &bot.deps.translator,
        );
        tokio::spawn(async move {
            if let Err(err) = http
                .interaction(app_id)
                .create_response(ix_id, &ix_token, &busy_response)
                .await
            {
                tracing::warn!(error = %err, interaction_id = %ix_id, "failed sending busy fallback interaction response");
            }
        });
    }
}

fn spawn_message_create_handler(
    bot: &DiscordBot,
    msg: Box<twilight_model::gateway::payload::incoming::MessageCreate>,
) {
    // Keep ticket inactivity updates on the reliable critical pool, independent of
    // sheddable passive XP work.
    if let Some(tw_gid) = msg.guild_id
        && let (Ok(gid), Ok(cid)) = (
            GuildId::new(tw_gid.get()),
            ChannelId::new(msg.channel_id.get()),
        )
    {
        let deps = bot.deps.clone();
        let _ = spawn_bounded(bot, true, "ticket_touch_activity", async move {
            if let Ok(svc) = ticket::build_ticket_service(&deps)
                && let Err(err) = svc
                    .touch_activity(gid, cid, SystemClock.now_epoch_ms())
                    .await
            {
                tracing::warn!(error = %err, "ticket touch_activity failed");
            }
        });
    }

    let bot_clone = bot.clone();
    let _ = spawn_bounded(bot, false, "message_xp", async move {
        if let Err(err) = economy::handle_message_xp(&msg, &bot_clone.cache, &bot_clone.deps).await
        {
            tracing::warn!(error = %err, "passive message XP handler failed");
        }
    });
}

fn spawn_legacy_guild_command_cleanup(
    bot: &DiscordBot,
    app_id: Id<ApplicationMarker>,
    ready: &twilight_model::gateway::payload::incoming::Ready,
) {
    if bot.config.dev_guild_id.is_some()
        || ready.guilds.is_empty()
        || bot
            .purged_legacy_guild_commands
            .swap(true, Ordering::SeqCst)
    {
        return;
    }

    let http = Arc::clone(&bot.http);
    let guild_ids: Vec<Id<GuildMarker>> = ready.guilds.iter().map(|g| g.id).collect();
    let admitted = spawn_bounded(bot, false, "legacy_command_cleanup", async move {
        match clear_guild_commands(&http, app_id, &guild_ids).await {
            Ok(cleared) => tracing::info!(
                cleared_guilds = cleared,
                "cleared stale per-guild slash commands so clean global tree applies"
            ),
            Err(err) => tracing::warn!(
                error = %err,
                "failed clearing legacy per-guild slash commands"
            ),
        }
    });
    if !admitted {
        // Reset guard so a subsequent Ready retries once capacity recovers.
        bot.purged_legacy_guild_commands
            .store(false, Ordering::SeqCst);
    }
}

fn spawn_audit_gateway_event(event: Event, bot: &DiscordBot) {
    let deps = bot.deps.clone();
    match event {
        Event::ChannelCreate(ev) => {
            let _ = spawn_bounded(bot, false, "channel_create", async move {
                let _ = handle_channel_audit_event(ChannelAuditEvent::Create(&ev), &deps).await;
            });
        }
        Event::ChannelUpdate(ev) => {
            let _ = spawn_bounded(bot, false, "channel_update", async move {
                let _ = handle_channel_audit_event(ChannelAuditEvent::Update(&ev), &deps).await;
            });
        }
        Event::ChannelDelete(ev) => {
            let _ = spawn_bounded(bot, false, "channel_delete", async move {
                let _ = handle_channel_audit_event(ChannelAuditEvent::Delete(&ev), &deps).await;
            });
        }
        Event::RoleCreate(ev) => {
            let _ = spawn_bounded(bot, false, "role_create", async move {
                let _ = handle_role_audit_event(RoleAuditEvent::Create(&ev), &deps).await;
            });
        }
        Event::RoleUpdate(ev) => {
            let _ = spawn_bounded(bot, false, "role_update", async move {
                let _ = handle_role_audit_event(RoleAuditEvent::Update(&ev), &deps).await;
            });
        }
        Event::RoleDelete(ev) => {
            let _ = spawn_bounded(bot, false, "role_delete", async move {
                let _ = handle_role_audit_event(RoleAuditEvent::Delete(&ev), &deps).await;
            });
        }
        Event::BanAdd(ev) => {
            let _ = spawn_bounded(bot, false, "ban_add", async move {
                let _ = handle_ban_audit_event(BanAuditEvent::Add(&ev), &deps).await;
            });
        }
        Event::BanRemove(ev) => {
            let _ = spawn_bounded(bot, false, "ban_remove", async move {
                let _ = handle_ban_audit_event(BanAuditEvent::Remove(&ev), &deps).await;
            });
        }
        Event::MessageUpdate(ev) => {
            let _ = spawn_bounded(bot, false, "message_update", async move {
                let _ = handle_message_audit_event(MessageAuditEvent::Update(&ev), &deps).await;
            });
        }
        Event::MessageDelete(ev) => {
            let _ = spawn_bounded(bot, false, "message_delete", async move {
                let _ = handle_message_audit_event(MessageAuditEvent::Delete(&ev), &deps).await;
            });
        }
        Event::MessageDeleteBulk(ev) => {
            let _ = spawn_bounded(bot, false, "message_delete_bulk", async move {
                let _ = handle_message_audit_event(MessageAuditEvent::DeleteBulk(&ev), &deps).await;
            });
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::commands::registered_commands;

    #[test]
    fn intents_event_flags_and_cache_are_minimally_scoped() {
        let intents = required_intents();
        assert!(intents.contains(Intents::GUILDS));
        assert!(intents.contains(Intents::GUILD_MEMBERS));
        assert!(intents.contains(Intents::GUILD_MODERATION));
        assert!(intents.contains(Intents::GUILD_MESSAGES));
        assert!(intents.contains(Intents::GUILD_VOICE_STATES));
        assert!(!intents.contains(Intents::GUILD_PRESENCES));
        assert!(!intents.contains(Intents::MESSAGE_CONTENT));

        let flags = wanted_event_flags();
        assert!(flags.contains(EventTypeFlags::INTERACTION_CREATE));
        assert!(flags.contains(EventTypeFlags::GUILD_CREATE));
        assert!(flags.contains(EventTypeFlags::BAN_ADD));
        assert!(flags.contains(EventTypeFlags::MEMBER_ADD));
        assert!(flags.contains(EventTypeFlags::MESSAGE_UPDATE));
        assert!(flags.contains(EventTypeFlags::MESSAGE_DELETE));
        assert!(flags.contains(EventTypeFlags::MESSAGE_DELETE_BULK));
        assert!(!flags.contains(EventTypeFlags::TYPING_START));
        assert!(!flags.contains(EventTypeFlags::PRESENCE_UPDATE));

        let _cache = default_cache();
    }

    #[tokio::test]
    async fn sync_command_tree_routes_dev_guild_vs_global() -> Result<(), Box<dyn std::error::Error>>
    {
        let server = MockServer::start().await;
        Mock::given(method("PUT"))
            .and(path("/api/v10/applications/111/guilds/222/commands"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/api/v10/applications/111/commands"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;

        let host = server.uri().trim_start_matches("http://").to_owned();
        let http = HttpClient::builder()
            .token("Bot test".to_owned())
            .proxy(host, true)
            .ratelimiter(None)
            .build();
        let commands = registered_commands();
        assert_eq!(commands.len(), 10);

        sync_command_tree(&http, Id::new(111), Some(Id::new(222)), &commands).await?;
        sync_command_tree(&http, Id::new(111), None, &commands).await?;
        Ok(())
    }

    #[tokio::test]
    async fn clear_guild_commands_empties_each_guild_command_tree()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = MockServer::start().await;
        Mock::given(method("PUT"))
            .and(path("/api/v10/applications/111/guilds/222/commands"))
            .and(wiremock::matchers::body_json(serde_json::json!([])))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/api/v10/applications/111/guilds/333/commands"))
            .and(wiremock::matchers::body_json(serde_json::json!([])))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .expect(1)
            .mount(&server)
            .await;

        let host = server.uri().trim_start_matches("http://").to_owned();
        let http = HttpClient::builder()
            .token("Bot test".to_owned())
            .proxy(host, true)
            .ratelimiter(None)
            .build();

        let cleared =
            clear_guild_commands(&http, Id::new(111), &[Id::new(222), Id::new(333)]).await?;
        assert_eq!(cleared, 2);
        Ok(())
    }

    #[tokio::test]
    async fn guild_delete_clears_only_target_guild_voice_states()
    -> Result<(), Box<dyn std::error::Error>> {
        let tracker = VoiceStateTracker::new();
        let g1 = GuildId::new(100)?;
        let g2 = GuildId::new(200)?;
        let u1 = UserId::new(10)?;
        let c1 = ChannelId::new(501)?;
        let c2 = ChannelId::new(502)?;

        let _ = tracker.apply_update(g1, u1, Some(c1)).await;
        let _ = tracker.apply_update(g2, u1, Some(c2)).await;

        handle_guild_delete(
            &GuildDelete {
                id: Id::new(100),
                unavailable: None,
            },
            &tracker,
        )
        .await;

        assert_eq!(tracker.current_channel(g1, u1).await, None);
        assert_eq!(tracker.current_channel(g2, u1).await, Some(c2));
        Ok(())
    }

    #[tokio::test]
    async fn bounded_event_spawner_enforces_cap_and_drains_cleanly() {
        let counter = Arc::new(AtomicUsize::new(0));
        let notify = Arc::new(Notify::new());
        let sem = Arc::new(Semaphore::new(1));
        let permit = Arc::clone(&sem).try_acquire_owned();
        assert!(permit.is_ok());
        assert!(Arc::clone(&sem).try_acquire_owned().is_err());

        counter.store(1, Ordering::Release);
        let guard = InFlightGuard {
            counter: Arc::clone(&counter),
            notify: Arc::clone(&notify),
            _permit: match permit {
                Ok(p) => p,
                Err(_) => return,
            },
        };
        let drain_counter = Arc::clone(&counter);
        let drain_notify = Arc::clone(&notify);
        let drain_task = tokio::spawn(async move {
            wait_for_in_flight_drain(&drain_counter, &drain_notify, Duration::from_secs(2)).await;
        });
        drop(guard);
        let _ = drain_task.await;
        assert_eq!(counter.load(Ordering::Acquire), 0);
        assert!(sem.try_acquire_owned().is_ok());
    }
}
