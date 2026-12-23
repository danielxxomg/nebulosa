//! Integration tests for T12a (`S2`, `S5`):
//! - `/economy` (`daily`, `coins`, `leaderboard` + pagination buttons, `rank` card + fallback)
//! - Passive message XP anti-spam (`handle_message_xp`) & `HighestOnly`/`Cumulative` role sync
//! - `/fun` (`dice`, `banana` with 1% `Dorada` isolation + card fallback, `8ball`)
//! - Unified Audit / `VoiceStateTracker` / Watchdog gateway pipeline

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use nebulosa_app::audit::{AuditEventInput, AuditService};
use nebulosa_app::economy_fun::{
    DeterministicRng, EconomyService, FunService, MessageXpOutcome, XpIgnoreReason,
};
use nebulosa_app::{
    AppError, AuditLogEntry, AuditLogRepo, BoxFuture, CardFormat, CardRenderPort,
    CardRenderRequest, ClockPort, DiscordGatewayPort, EconomyRepo, GuildConfigRepo,
    GuildConfigService, HelpCatalog, NebulosaCaches, RenderedCard, StoragePort, SystemClock,
    Translator,
};
use nebulosa_discord::audit_pipeline::{
    BanAuditEvent, ChannelAuditEvent, MessageAuditEvent, RoleAuditEvent, VoiceStateTracker,
    VoiceTransition, handle_ban_audit_event, handle_channel_audit_event,
    handle_message_audit_event, handle_role_audit_event, handle_voice_state_update,
    record_watchdog_alert,
};
use nebulosa_discord::commands::economy::{
    create_command as create_economy_command, format_leaderboard_custom_id,
    handle_component as handle_economy_component, handle_interaction as handle_economy_interaction,
    handle_message_xp, parse_leaderboard_custom_id,
};
use nebulosa_discord::commands::fun::{
    create_command as create_fun_command, handle_interaction as handle_fun_interaction,
};
use nebulosa_discord::{BotDependencies, validate_v2_components};
use nebulosa_domain::{
    BananaVariant, ChannelId, DAILY_COOLDOWN_MS, DAILY_GRACE_WINDOW_MS, GuildConfig, GuildId,
    LeaderboardEntry, LeaderboardSort, LevelRoleMode, LevelRoleTier, Locale, MemberEconomy,
    MessageId, RoleId, UserId, sort_leaderboard,
};
use twilight_cache_inmemory::DefaultInMemoryCache;
use twilight_model::application::command::CommandType;
use twilight_model::application::interaction::application_command::{
    CommandData, CommandDataOption, CommandOptionValue,
};
use twilight_model::application::interaction::message_component::MessageComponentInteractionData;
use twilight_model::application::interaction::{
    Interaction, InteractionContextType, InteractionData, InteractionType,
};
use twilight_model::channel::message::MessageFlags;
use twilight_model::channel::{Channel, Message};
use twilight_model::gateway::payload::incoming::{
    BanAdd, ChannelCreate, GuildCreate, MessageDelete, MessageDeleteBulk, MessageUpdate,
    RoleCreate, RoleDelete, VoiceStateUpdate,
};
use twilight_model::guild::{
    AfkTimeout, DefaultMessageNotificationLevel, ExplicitContentFilter, Guild, Member, MemberFlags,
    MfaLevel, NSFWLevel, PartialMember, Permissions, PremiumTier, Role, RoleColors, RoleFlags,
    SystemChannelFlags, VerificationLevel,
};
use twilight_model::id::Id;
use twilight_model::oauth::ApplicationIntegrationMap;
use twilight_model::user::{User, UserFlags};
use twilight_model::util::Timestamp;
use twilight_model::voice::VoiceState;

#[derive(Default)]
struct InMemoryGuildRepo {
    rows: Mutex<HashMap<GuildId, GuildConfig>>,
}

impl GuildConfigRepo for InMemoryGuildRepo {
    fn get_guild_config(
        &self,
        guild_id: GuildId,
    ) -> BoxFuture<'_, Result<Option<GuildConfig>, AppError>> {
        Box::pin(async move {
            let guard = self
                .rows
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
                .rows
                .lock()
                .map_err(|e| AppError::Storage(e.to_string()))?;
            guard.insert(config.guild_id, config.clone());
            Ok(())
        })
    }
}

#[derive(Default)]
struct InMemoryEconomyRepo {
    rows: Mutex<HashMap<(GuildId, UserId), MemberEconomy>>,
    list_all_calls: AtomicUsize,
}

impl EconomyRepo for InMemoryEconomyRepo {
    fn get_member_economy(
        &self,
        guild_id: GuildId,
        user_id: UserId,
    ) -> BoxFuture<'_, Result<Option<MemberEconomy>, AppError>> {
        Box::pin(async move {
            let guard = self
                .rows
                .lock()
                .map_err(|e| AppError::Storage(e.to_string()))?;
            Ok(guard.get(&(guild_id, user_id)).cloned())
        })
    }

    fn upsert_member_economy<'a>(
        &'a self,
        member: &'a MemberEconomy,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let mut guard = self
                .rows
                .lock()
                .map_err(|e| AppError::Storage(e.to_string()))?;
            guard.insert((member.guild_id, member.user_id), member.clone());
            Ok(())
        })
    }

    fn list_leaderboard(
        &self,
        guild_id: GuildId,
        sort: LeaderboardSort,
        limit: u32,
        offset: u32,
    ) -> BoxFuture<'_, Result<Vec<LeaderboardEntry>, AppError>> {
        Box::pin(async move {
            let all = self.list_all_member_scores(guild_id, sort).await?;
            Ok(all
                .into_iter()
                .skip(offset as usize)
                .take(limit as usize)
                .collect())
        })
    }

    fn list_all_member_scores(
        &self,
        guild_id: GuildId,
        sort: LeaderboardSort,
    ) -> BoxFuture<'_, Result<Vec<LeaderboardEntry>, AppError>> {
        Box::pin(async move {
            self.list_all_calls.fetch_add(1, Ordering::SeqCst);
            let guard = self
                .rows
                .lock()
                .map_err(|e| AppError::Storage(e.to_string()))?;
            let mut out: Vec<LeaderboardEntry> = guard
                .values()
                .filter(|m| m.guild_id == guild_id)
                .map(|m| LeaderboardEntry {
                    user_id: m.user_id,
                    score: match sort {
                        LeaderboardSort::Xp => m.xp,
                        LeaderboardSort::Coins => m.coins,
                    },
                    level: m.level,
                    updated_at_epoch_ms: m.updated_at_epoch_ms,
                    rank: None,
                })
                .collect();
            sort_leaderboard(&mut out);
            Ok(out)
        })
    }
}

#[derive(Default)]
struct InMemoryAuditRepo {
    entries: Mutex<Vec<AuditLogEntry>>,
}

impl AuditLogRepo for InMemoryAuditRepo {
    fn record_audit_log<'a>(
        &'a self,
        entry: &'a AuditLogEntry,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let mut guard = self
                .entries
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
                .entries
                .lock()
                .map_err(|e| AppError::Storage(e.to_string()))?;
            let mut out: Vec<AuditLogEntry> = guard
                .iter()
                .filter(|e| e.guild_id == guild_id)
                .cloned()
                .collect();
            out.sort_by(|a, b| {
                b.created_at_epoch_ms
                    .cmp(&a.created_at_epoch_ms)
                    .then_with(|| b.id.cmp(&a.id))
            });
            out.truncate(limit as usize);
            Ok(out)
        })
    }
}

struct StubStorage;
impl StoragePort for StubStorage {
    fn backend_name(&self) -> &'static str {
        "turso-local+supabase-outbox"
    }
}

struct MockCardRenderer {
    fail: bool,
    calls: AtomicUsize,
}

impl MockCardRenderer {
    fn ok() -> Self {
        Self {
            fail: false,
            calls: AtomicUsize::new(0),
        }
    }

    fn failing() -> Self {
        Self {
            fail: true,
            calls: AtomicUsize::new(0),
        }
    }
}

impl CardRenderPort for MockCardRenderer {
    fn supports_animated_webp(&self) -> bool {
        true
    }

    fn render_card(
        &self,
        _request: CardRenderRequest,
    ) -> BoxFuture<'_, Result<RenderedCard, AppError>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                Err(AppError::Render("simulated render failure".to_owned()))
            } else {
                Ok(RenderedCard {
                    bytes: b"RIFF0000WEBPVP8X".to_vec(),
                    format: CardFormat::AnimatedWebp,
                })
            }
        })
    }
}

type RecordedRoleSync = (GuildId, UserId, Vec<RoleId>, Vec<RoleId>);

#[derive(Default)]
struct SpyGateway {
    fail_channel_send: bool,
    messages: Mutex<Vec<(GuildId, ChannelId, String)>>,
    role_syncs: Mutex<Vec<RecordedRoleSync>>,
}

impl DiscordGatewayPort for SpyGateway {
    fn send_channel_message<'a>(
        &'a self,
        guild_id: GuildId,
        channel_id: ChannelId,
        text: &'a str,
    ) -> BoxFuture<'a, Result<MessageId, AppError>> {
        Box::pin(async move {
            if self.fail_channel_send {
                return Err(AppError::Discord("channel send failed".to_owned()));
            }
            let mut guard = self
                .messages
                .lock()
                .map_err(|e| AppError::Discord(e.to_string()))?;
            guard.push((guild_id, channel_id, text.to_owned()));
            Ok(MessageId::new(
                10_000 + u64::try_from(guard.len()).unwrap_or(1),
            )?)
        })
    }

    fn send_direct_message<'a>(
        &'a self,
        _user_id: UserId,
        _text: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async { Ok(()) })
    }

    fn apply_timeout<'a>(
        &'a self,
        _guild_id: GuildId,
        _user_id: UserId,
        _duration_secs: u64,
        _reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async { Ok(()) })
    }

    fn remove_timeout<'a>(
        &'a self,
        _guild_id: GuildId,
        _user_id: UserId,
        _reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async { Ok(()) })
    }

    fn kick_member<'a>(
        &'a self,
        _guild_id: GuildId,
        _user_id: UserId,
        _reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async { Ok(()) })
    }

    fn ban_member<'a>(
        &'a self,
        _guild_id: GuildId,
        _user_id: UserId,
        _delete_message_seconds: u32,
        _reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async { Ok(()) })
    }

    fn unban_member<'a>(
        &'a self,
        _guild_id: GuildId,
        _user_id: UserId,
        _reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async { Ok(()) })
    }

    fn sync_member_roles<'a>(
        &'a self,
        guild_id: GuildId,
        user_id: UserId,
        add_roles: &'a [RoleId],
        remove_roles: &'a [RoleId],
        _reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let mut guard = self
                .role_syncs
                .lock()
                .map_err(|e| AppError::Discord(e.to_string()))?;
            guard.push((guild_id, user_id, add_roles.to_vec(), remove_roles.to_vec()));
            Ok(())
        })
    }
}

struct MutableClock(Mutex<i64>);

impl MutableClock {
    fn new(now_ms: i64) -> Self {
        Self(Mutex::new(now_ms))
    }

    fn advance(&self, delta_ms: i64) {
        if let Ok(mut guard) = self.0.lock() {
            *guard += delta_ms;
        }
    }
}

impl ClockPort for MutableClock {
    fn now_epoch_ms(&self) -> i64 {
        self.0.lock().map_or(0, |g| *g)
    }
}

struct TestHarness {
    deps: BotDependencies,
    guild_repo: Arc<InMemoryGuildRepo>,
    economy_repo: Arc<InMemoryEconomyRepo>,
    audit_repo: Arc<InMemoryAuditRepo>,
    gateway: Arc<SpyGateway>,
    renderer: Arc<MockCardRenderer>,
}

fn build_harness(
    renderer: Arc<MockCardRenderer>,
    gateway: Arc<SpyGateway>,
) -> Result<TestHarness, Box<dyn std::error::Error>> {
    let guild_repo = Arc::new(InMemoryGuildRepo::default());
    let economy_repo = Arc::new(InMemoryEconomyRepo::default());
    let audit_repo = Arc::new(InMemoryAuditRepo::default());
    let caches = NebulosaCaches::new(64, 128);
    let translator = Arc::new(Translator::new()?);
    let guild_configs = Arc::new(GuildConfigService::new(guild_repo.clone(), caches.clone()));

    let deps = BotDependencies::new(
        guild_configs,
        Arc::new(HelpCatalog::standard()),
        translator,
        caches,
        Arc::new(StubStorage),
        renderer.clone(),
    )
    .with_economy_repo(economy_repo.clone())
    .with_audit_repo(audit_repo.clone())
    .with_gateway(gateway.clone());

    Ok(TestHarness {
        deps,
        guild_repo,
        economy_repo,
        audit_repo,
        gateway,
        renderer,
    })
}

fn make_user(id: u64, name: &str, bot: bool) -> User {
    User {
        accent_color: None,
        avatar: None,
        avatar_decoration: None,
        avatar_decoration_data: None,
        banner: None,
        bot,
        discriminator: 0,
        email: None,
        flags: Some(UserFlags::empty()),
        global_name: Some(name.to_owned()),
        id: Id::new(id),
        locale: None,
        mfa_enabled: None,
        name: name.to_lowercase(),
        premium_type: None,
        primary_guild: None,
        public_flags: None,
        system: None,
        verified: None,
    }
}

fn make_role(id: u64, name: &str, position: i64, permissions: Permissions) -> Role {
    Role {
        #[allow(deprecated)]
        color: 0,
        colors: RoleColors {
            primary_color: 0,
            secondary_color: None,
            tertiary_color: None,
        },
        flags: RoleFlags::empty(),
        hoist: false,
        icon: None,
        id: Id::new(id),
        managed: false,
        mentionable: false,
        name: name.to_owned(),
        permissions,
        position,
        tags: None,
        unicode_emoji: None,
    }
}

fn make_member(user: User, roles: Vec<Id<twilight_model::id::marker::RoleMarker>>) -> Member {
    Member {
        avatar: None,
        avatar_decoration_data: None,
        banner: None,
        communication_disabled_until: None,
        deaf: false,
        flags: MemberFlags::empty(),
        joined_at: Timestamp::from_secs(1_700_000_000).ok(),
        mute: false,
        nick: None,
        pending: false,
        premium_since: None,
        roles,
        user,
    }
}

fn seed_cache() -> DefaultInMemoryCache {
    let cache = nebulosa_discord::default_cache();
    let guild = Guild {
        afk_channel_id: None,
        afk_timeout: AfkTimeout::FIVE_MINUTES,
        application_id: None,
        approximate_member_count: Some(42),
        approximate_presence_count: None,
        banner: None,
        channels: Vec::new(),
        default_message_notifications: DefaultMessageNotificationLevel::Mentions,
        description: None,
        discovery_splash: None,
        emojis: Vec::new(),
        explicit_content_filter: ExplicitContentFilter::None,
        features: Vec::new(),
        guild_scheduled_events: Vec::new(),
        icon: None,
        id: Id::new(100),
        joined_at: None,
        large: false,
        max_members: None,
        max_presences: None,
        max_stage_video_channel_users: None,
        max_video_channel_users: None,
        member_count: Some(42),
        members: vec![
            make_member(make_user(1, "Alice", false), vec![Id::new(201)]),
            make_member(make_user(2, "Bob", false), vec![]),
        ],
        mfa_level: MfaLevel::None,
        name: "Nebulosa Prime".to_owned(),
        nsfw_level: NSFWLevel::Default,
        owner_id: Id::new(1),
        owner: None,
        permissions: Some(Permissions::ADMINISTRATOR),
        preferred_locale: "en-US".to_owned(),
        premium_progress_bar_enabled: false,
        premium_subscription_count: Some(0),
        premium_tier: PremiumTier::None,
        presences: Vec::new(),
        public_updates_channel_id: None,
        roles: vec![make_role(201, "Tier1", 10, Permissions::VIEW_CHANNEL)],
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
        verification_level: VerificationLevel::None,
        voice_states: Vec::new(),
        widget_channel_id: None,
        widget_enabled: None,
    };
    cache.update(&GuildCreate::Available(guild));
    cache
}

fn make_command_interaction(
    guild_id: u64,
    user: User,
    name: &str,
    sub_name: &str,
    sub_options: Vec<CommandDataOption>,
) -> Interaction {
    #[allow(deprecated)]
    Interaction {
        app_permissions: Some(Permissions::ADMINISTRATOR),
        application_id: Id::new(555),
        attachment_size_limit: 0,
        authorizing_integration_owners: ApplicationIntegrationMap {
            guild: None,
            user: None,
        },
        channel: None,
        channel_id: Some(Id::new(700)),
        context: Some(InteractionContextType::Guild),
        data: Some(InteractionData::ApplicationCommand(Box::new(CommandData {
            guild_id: Some(Id::new(guild_id)),
            id: Id::new(900),
            kind: CommandType::ChatInput,
            name: name.to_owned(),
            options: vec![CommandDataOption {
                name: sub_name.to_owned(),
                value: CommandOptionValue::SubCommand(sub_options),
            }],
            resolved: None,
            target_id: None,
        }))),
        entitlements: Vec::new(),
        guild: None,
        guild_id: Some(Id::new(guild_id)),
        guild_locale: Some("en-US".to_owned()),
        id: Id::new(800),
        kind: InteractionType::ApplicationCommand,
        locale: Some("en-US".to_owned()),
        member: Some(PartialMember {
            avatar: None,
            avatar_decoration_data: None,
            banner: None,
            communication_disabled_until: None,
            deaf: false,
            flags: MemberFlags::empty(),
            joined_at: Timestamp::from_secs(1_700_000_000).ok(),
            mute: false,
            nick: None,
            permissions: Some(Permissions::ADMINISTRATOR),
            premium_since: None,
            roles: Vec::new(),
            user: Some(user),
        }),
        message: None,
        token: "test-token".to_owned(),
        user: None,
    }
}

fn make_component_interaction(guild_id: u64, user: User, custom_id: &str) -> Interaction {
    #[allow(deprecated)]
    Interaction {
        app_permissions: Some(Permissions::ADMINISTRATOR),
        application_id: Id::new(555),
        attachment_size_limit: 0,
        authorizing_integration_owners: ApplicationIntegrationMap {
            guild: None,
            user: None,
        },
        channel: None,
        channel_id: Some(Id::new(700)),
        context: Some(InteractionContextType::Guild),
        data: Some(InteractionData::MessageComponent(Box::new(
            MessageComponentInteractionData {
                custom_id: custom_id.to_owned(),
                component_type: twilight_model::channel::message::component::ComponentType::Button,
                values: Vec::new(),
                resolved: None,
            },
        ))),
        entitlements: Vec::new(),
        guild: None,
        guild_id: Some(Id::new(guild_id)),
        guild_locale: Some("en-US".to_owned()),
        id: Id::new(801),
        kind: InteractionType::MessageComponent,
        locale: Some("en-US".to_owned()),
        member: Some(PartialMember {
            avatar: None,
            avatar_decoration_data: None,
            banner: None,
            communication_disabled_until: None,
            deaf: false,
            flags: MemberFlags::empty(),
            joined_at: Timestamp::from_secs(1_700_000_000).ok(),
            mute: false,
            nick: None,
            permissions: Some(Permissions::ADMINISTRATOR),
            premium_since: None,
            roles: Vec::new(),
            user: Some(user),
        }),
        message: None,
        token: "test-token".to_owned(),
        user: None,
    }
}

fn cmd_data(ix: &Interaction) -> Result<&CommandData, Box<dyn std::error::Error>> {
    let Some(InteractionData::ApplicationCommand(cmd)) = ix.data.as_ref() else {
        return Err("missing command data".into());
    };
    Ok(cmd)
}

fn comp_data(
    ix: &Interaction,
) -> Result<&MessageComponentInteractionData, Box<dyn std::error::Error>> {
    let Some(InteractionData::MessageComponent(comp)) = ix.data.as_ref() else {
        return Err("missing component data".into());
    };
    Ok(comp)
}

fn make_text_message(
    id: &str,
    channel_id: &str,
    user_id: &str,
    bot: bool,
    content: &str,
    roles: &[&str],
) -> Result<Message, serde_json::Error> {
    let member = if roles.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::json!({
            "deaf": false,
            "mute": false,
            "flags": 0,
            "joined_at": "2025-01-01T00:00:00.000000+00:00",
            "roles": roles
        })
    };
    let mut obj = serde_json::json!({
        "id": id,
        "channel_id": channel_id,
        "guild_id": "100",
        "author": { "id": user_id, "username": "member", "discriminator": "0", "bot": bot },
        "content": content,
        "timestamp": "2025-01-01T00:00:00.000000+00:00",
        "tts": false,
        "mention_everyone": false,
        "mentions": [],
        "mention_roles": [],
        "attachments": [],
        "embeds": [],
        "pinned": false,
        "type": 0
    });
    if !member.is_null() {
        obj["member"] = member;
    }
    serde_json::from_value(obj)
}

#[test]
fn economy_and_fun_commands_have_5_locale_descriptions_and_expected_subcommands() {
    let econ = create_economy_command();
    assert_eq!(econ.name, "economy");
    let econ_locs = econ.description_localizations.as_ref();
    assert!(econ_locs.is_some_and(|m| {
        m.contains_key("es-ES")
            && m.contains_key("es-419")
            && m.contains_key("ja")
            && m.contains_key("zh-CN")
    }));
    let econ_subs: Vec<&str> = econ.options.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(econ_subs, vec!["daily", "coins", "leaderboard", "rank"]);

    let fun = create_fun_command();
    assert_eq!(fun.name, "fun");
    let fun_locs = fun.description_localizations.as_ref();
    assert!(fun_locs.is_some_and(|m| {
        m.contains_key("es-ES")
            && m.contains_key("es-419")
            && m.contains_key("ja")
            && m.contains_key("zh-CN")
    }));
    let fun_subs: Vec<&str> = fun.options.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(fun_subs, vec!["dice", "banana", "8ball"]);

    let cid = format_leaderboard_custom_id(LeaderboardSort::Coins, 3);
    assert_eq!(cid, "v2:economy:lb:coins:3");
    assert_eq!(
        parse_leaderboard_custom_id(&cid),
        Some((LeaderboardSort::Coins, 3))
    );
}

#[tokio::test]
async fn economy_daily_coins_rank_card_and_fallback_flow() -> Result<(), Box<dyn std::error::Error>>
{
    let h = build_harness(
        Arc::new(MockCardRenderer::ok()),
        Arc::new(SpyGateway::default()),
    )?;
    let cache = seed_cache();
    let gid = GuildId::new(100)?;
    let mut cfg = GuildConfig::new(gid);
    cfg.locale = Locale::En;
    h.guild_repo.upsert_guild_config(&cfg).await?;

    let alice = make_user(1, "Alice", false);

    // 1) /economy daily succeeds, second immediate call returns ephemeral cooldown.
    let daily_ix = make_command_interaction(100, alice.clone(), "economy", "daily", vec![]);
    let daily_cmd = cmd_data(&daily_ix)?;
    let resp1 = handle_economy_interaction(&daily_ix, daily_cmd, &cache, &h.deps).await?;
    let data1 = resp1.data.as_ref().ok_or("missing response data")?;
    assert_eq!(data1.flags, Some(MessageFlags::IS_COMPONENTS_V2));
    let comps1 = data1.components.as_ref().ok_or("missing components")?;
    validate_v2_components(comps1)?;
    let json1 = serde_json::to_string(comps1)?;
    assert!(json1.contains("100 coins"));

    let resp2 = handle_economy_interaction(&daily_ix, daily_cmd, &cache, &h.deps).await?;
    let data2 = resp2.data.as_ref().ok_or("missing response data")?;
    assert_eq!(
        data2.flags,
        Some(MessageFlags::EPHEMERAL | MessageFlags::IS_COMPONENTS_V2)
    );

    // 2) /economy coins reflects updated balance.
    let coins_ix = make_command_interaction(100, alice.clone(), "economy", "coins", vec![]);
    let coins_cmd = cmd_data(&coins_ix)?;
    let coins_resp = handle_economy_interaction(&coins_ix, coins_cmd, &cache, &h.deps).await?;
    let coins_json = serde_json::to_string(
        coins_resp
            .data
            .as_ref()
            .and_then(|d| d.components.as_ref())
            .ok_or("missing coins components")?,
    )?;
    assert!(coins_json.contains("100"));

    // 3) /economy rank renders AnimatedWebp attachment (`rank.webp`).
    let rank_ix = make_command_interaction(100, alice.clone(), "economy", "rank", vec![]);
    let rank_cmd = cmd_data(&rank_ix)?;
    let rank_resp = handle_economy_interaction(&rank_ix, rank_cmd, &cache, &h.deps).await?;
    let rank_data = rank_resp.data.as_ref().ok_or("missing rank data")?;
    assert_eq!(rank_data.flags, Some(MessageFlags::IS_COMPONENTS_V2));
    assert_eq!(rank_data.attachments.as_ref().map(Vec::len), Some(1));
    let rank_comps = rank_data
        .components
        .as_ref()
        .ok_or("missing rank components")?;
    validate_v2_components(rank_comps)?;
    assert!(serde_json::to_string(rank_comps)?.contains("attachment://rank.webp"));
    assert_eq!(h.renderer.calls.load(Ordering::SeqCst), 1);

    // 4) Failing renderer degrades gracefully to V2 text without failing /economy rank.
    let failing_h = build_harness(
        Arc::new(MockCardRenderer::failing()),
        Arc::new(SpyGateway::default()),
    )?;
    failing_h.guild_repo.upsert_guild_config(&cfg).await?;
    let fallback_resp =
        handle_economy_interaction(&rank_ix, rank_cmd, &cache, &failing_h.deps).await?;
    let fallback_data = fallback_resp.data.as_ref().ok_or("missing fallback data")?;
    assert!(fallback_data.attachments.as_ref().is_none_or(Vec::is_empty));
    let fallback_comps = fallback_data
        .components
        .as_ref()
        .ok_or("missing fallback components")?;
    validate_v2_components(fallback_comps)?;
    assert!(serde_json::to_string(fallback_comps)?.contains("Progress:"));
    Ok(())
}

#[tokio::test]
async fn economy_leaderboard_pagination_tie_breaks_and_cache_invalidation()
-> Result<(), Box<dyn std::error::Error>> {
    let h = build_harness(
        Arc::new(MockCardRenderer::ok()),
        Arc::new(SpyGateway::default()),
    )?;
    let cache = seed_cache();
    let gid = GuildId::new(100)?;
    let mut cfg = GuildConfig::new(gid);
    cfg.locale = Locale::En;
    h.guild_repo.upsert_guild_config(&cfg).await?;

    // Insert 12 members so page 1 has 10 entries and page 2 has 2 entries.
    // Give uid 20 and uid 10 identical scores & timestamps to test user_id ASC tie-break.
    for raw_id in 1_u64..=12 {
        let uid = UserId::new(raw_id)?;
        let mut m = MemberEconomy::new(gid, uid, 1_000);
        m.xp = if raw_id <= 2 {
            5_000
        } else {
            (20 - raw_id) * 100
        };
        m.updated_at_epoch_ms = if raw_id == 1 { 200 } else { 100 };
        h.economy_repo.upsert_member_economy(&m).await?;
    }

    let alice = make_user(1, "Alice", false);
    let lb_ix = make_command_interaction(100, alice.clone(), "economy", "leaderboard", vec![]);
    let lb_cmd = cmd_data(&lb_ix)?;

    let p1_resp = handle_economy_interaction(&lb_ix, lb_cmd, &cache, &h.deps).await?;
    let p1_comps = p1_resp
        .data
        .as_ref()
        .and_then(|d| d.components.as_ref())
        .ok_or("missing page 1 components")?;
    validate_v2_components(p1_comps)?;
    let p1_json = serde_json::to_string(p1_comps)?;
    // User 2 had earlier updated_at_epoch_ms (100 < 200), so #1 is User 2 before User 1.
    let pos_u2 = p1_json.find("<@2>").ok_or("missing user 2")?;
    let pos_u1 = p1_json.find("<@1>").ok_or("missing user 1")?;
    assert!(pos_u2 < pos_u1);
    assert!(p1_json.contains("v2:economy:lb:xp:2"));

    // Second hit on page 1 uses Moka L1 cache (no additional repo list_all call).
    let calls_before = h.economy_repo.list_all_calls.load(Ordering::SeqCst);
    let _ = handle_economy_interaction(&lb_ix, lb_cmd, &cache, &h.deps).await?;
    assert_eq!(
        h.economy_repo.list_all_calls.load(Ordering::SeqCst),
        calls_before
    );

    // Click Next button (`v2:economy:lb:xp:2`) via component handler.
    let btn_ix = make_component_interaction(100, alice, "v2:economy:lb:xp:2");
    let btn_data = comp_data(&btn_ix)?;
    let p2_resp = handle_economy_component(&btn_ix, btn_data, &cache, &h.deps).await?;
    let p2_comps = p2_resp
        .data
        .as_ref()
        .and_then(|d| d.components.as_ref())
        .ok_or("missing page 2 components")?;
    validate_v2_components(p2_comps)?;
    let p2_json = serde_json::to_string(p2_comps)?;
    assert!(p2_json.contains("#11"));
    assert!(p2_json.contains("#12"));
    assert!(p2_json.contains("Page 2"));

    // Verify rolling 48h grace window + cache invalidation via EconomyService with MutableClock.
    let clock = Arc::new(MutableClock::new(SystemClock.now_epoch_ms() + 61_000));
    let service = EconomyService::new(
        Arc::clone(&h.deps.guild_configs),
        Arc::clone(&h.economy_repo) as Arc<dyn EconomyRepo>,
        h.deps.caches.clone(),
        Arc::clone(&h.deps.translator),
    )
    .with_clock(clock.clone());
    let u99 = UserId::new(99)?;
    let _ = service.claim_daily(gid, u99).await?;
    assert!(
        h.deps
            .caches
            .get_leaderboard(nebulosa_domain::LeaderboardKey::new(
                gid,
                LeaderboardSort::Xp,
                1
            )?)
            .await
            .is_none()
    );
    clock.advance(DAILY_GRACE_WINDOW_MS - 1_000);
    let second = service.claim_daily(gid, u99).await?;
    assert_eq!(second.member.daily_streak, 2);
    clock.advance(DAILY_COOLDOWN_MS + DAILY_GRACE_WINDOW_MS);
    let third = service.claim_daily(gid, u99).await?;
    assert_eq!(third.member.daily_streak, 1);
    Ok(())
}

async fn setup_xp_guild(
    h: &TestHarness,
    gid: GuildId,
    ignored_ch: ChannelId,
    notify_ch: ChannelId,
    r1: RoleId,
    r2: RoleId,
) -> Result<GuildConfig, AppError> {
    let mut cfg = GuildConfig::new(gid);
    cfg.locale = Locale::En;
    cfg.xp.xp_per_message = 100;
    cfg.xp.cooldown_secs = 60;
    cfg.xp.min_chars = 3;
    cfg.xp.base_xp = 100;
    cfg.xp.ignored_channels.insert(ignored_ch);
    cfg.xp.notify_channel_id = Some(notify_ch);
    cfg.xp.level_role_mode = LevelRoleMode::HighestOnly;
    cfg.xp.level_roles = vec![
        LevelRoleTier {
            level: 1,
            role_id: r1,
        },
        LevelRoleTier {
            level: 2,
            role_id: r2,
        },
    ];
    h.guild_repo.upsert_guild_config(&cfg).await?;
    Ok(cfg)
}

#[tokio::test]
async fn passive_message_xp_enforces_antispam_and_notify_channel()
-> Result<(), Box<dyn std::error::Error>> {
    let h = build_harness(
        Arc::new(MockCardRenderer::ok()),
        Arc::new(SpyGateway::default()),
    )?;
    let cache = seed_cache();
    let gid = GuildId::new(100)?;
    let ignored_ch = ChannelId::new(701)?;
    let notify_ch = ChannelId::new(702)?;
    let r1 = RoleId::new(201)?;
    let r2 = RoleId::new(202)?;
    let _cfg = setup_xp_guild(&h, gid, ignored_ch, notify_ch, r1, r2).await?;

    let bot_msg = make_text_message("1", "700", "50", true, "hello from bot", &[])?;
    assert!(matches!(
        handle_message_xp(&bot_msg, &cache, &h.deps).await?,
        Some(MessageXpOutcome::Ignored {
            reason: XpIgnoreReason::Bot
        })
    ));
    let short_msg = make_text_message("2", "700", "2", false, "ok", &[])?;
    assert!(matches!(
        handle_message_xp(&short_msg, &cache, &h.deps).await?,
        Some(MessageXpOutcome::Ignored {
            reason: XpIgnoreReason::TooShort
        })
    ));
    let ignored_msg = make_text_message("3", "701", "2", false, "ignored text", &[])?;
    assert!(matches!(
        handle_message_xp(&ignored_msg, &cache, &h.deps).await?,
        Some(MessageXpOutcome::Ignored {
            reason: XpIgnoreReason::IgnoredChannel
        })
    ));

    let valid_msg = make_text_message("4", "700", "2", false, "stellar greeting!", &["999"])?;
    let Some(MessageXpOutcome::Awarded {
        leveled_up,
        added_roles,
        removed_roles,
        announced_channel_id,
        ..
    }) = handle_message_xp(&valid_msg, &cache, &h.deps).await?
    else {
        return Err("expected Awarded outcome for lvl 1".into());
    };
    assert_eq!(leveled_up, Some(1));
    assert_eq!(added_roles, vec![r1]);
    assert_eq!(removed_roles, Vec::<RoleId>::new());
    assert_eq!(announced_channel_id, Some(notify_ch));

    assert!(matches!(
        handle_message_xp(&valid_msg, &cache, &h.deps).await?,
        Some(MessageXpOutcome::Ignored {
            reason: XpIgnoreReason::Cooldown
        })
    ));
    Ok(())
}

#[tokio::test]
async fn passive_message_xp_cumulative_mode_preserves_prior_roles()
-> Result<(), Box<dyn std::error::Error>> {
    let h = build_harness(
        Arc::new(MockCardRenderer::ok()),
        Arc::new(SpyGateway::default()),
    )?;
    let gid = GuildId::new(100)?;
    let active_ch = ChannelId::new(700)?;
    let ignored_ch = ChannelId::new(701)?;
    let notify_ch = ChannelId::new(702)?;
    let r1 = RoleId::new(201)?;
    let r2 = RoleId::new(202)?;
    let unrelated = RoleId::new(999)?;

    let mut cfg = setup_xp_guild(&h, gid, ignored_ch, notify_ch, r1, r2).await?;
    cfg.xp.level_role_mode = LevelRoleMode::Cumulative;
    cfg.xp.xp_per_message = 300;
    cfg.xp.notify_channel_id = None;
    h.guild_repo.upsert_guild_config(&cfg).await?;
    h.deps.caches.invalidate_guild_config(gid).await;

    let clock = Arc::new(MutableClock::new(SystemClock.now_epoch_ms() + 61_000));
    let service = EconomyService::new(
        Arc::clone(&h.deps.guild_configs),
        Arc::clone(&h.economy_repo) as Arc<dyn EconomyRepo>,
        h.deps.caches.clone(),
        Arc::clone(&h.deps.translator),
    )
    .with_gateway(Arc::clone(&h.gateway) as Arc<dyn DiscordGatewayPort>)
    .with_clock(clock);

    let bob_id = UserId::new(2)?;
    let lvl2 = service
        .award_message_xp(
            gid,
            bob_id,
            active_ch,
            "level two!",
            false,
            &[unrelated, r1],
        )
        .await?;
    match lvl2 {
        MessageXpOutcome::Awarded {
            leveled_up,
            added_roles,
            removed_roles,
            announced_channel_id,
            ..
        } => {
            assert_eq!(leveled_up, Some(2));
            assert_eq!(added_roles, vec![r2]);
            assert_eq!(removed_roles, Vec::<RoleId>::new());
            assert_eq!(announced_channel_id, Some(active_ch));
        }
        other @ MessageXpOutcome::Ignored { .. } => {
            return Err(format!("expected Awarded outcome, got {other:?}").into());
        }
    }

    let syncs = h
        .gateway
        .role_syncs
        .lock()
        .map_err(|e| AppError::Discord(e.to_string()))?;
    assert_eq!(syncs.len(), 1);
    Ok(())
}

#[tokio::test]
async fn fun_commands_and_banana_dorada_isolation_and_fallback_work()
-> Result<(), Box<dyn std::error::Error>> {
    let h = build_harness(
        Arc::new(MockCardRenderer::ok()),
        Arc::new(SpyGateway::default()),
    )?;
    let cache = seed_cache();
    let gid = GuildId::new(100)?;
    let mut cfg = GuildConfig::new(gid);
    cfg.locale = Locale::En;
    h.guild_repo.upsert_guild_config(&cfg).await?;

    let alice = make_user(1, "Alice", false);

    // /fun dice
    let dice_ix = make_command_interaction(
        100,
        alice.clone(),
        "fun",
        "dice",
        vec![
            CommandDataOption {
                name: "sides".to_owned(),
                value: CommandOptionValue::Integer(20),
            },
            CommandDataOption {
                name: "count".to_owned(),
                value: CommandOptionValue::Integer(2),
            },
        ],
    );
    let dice_resp = handle_fun_interaction(&dice_ix, cmd_data(&dice_ix)?, &cache, &h.deps).await?;
    let dice_comps = dice_resp
        .data
        .as_ref()
        .and_then(|d| d.components.as_ref())
        .ok_or("missing dice components")?;
    validate_v2_components(dice_comps)?;
    assert!(serde_json::to_string(dice_comps)?.contains("d20"));

    // /fun 8ball
    let ball_ix = make_command_interaction(
        100,
        alice.clone(),
        "fun",
        "8ball",
        vec![CommandDataOption {
            name: "question".to_owned(),
            value: CommandOptionValue::String("Will Nebulosa soar?".to_owned()),
        }],
    );
    let ball_resp = handle_fun_interaction(&ball_ix, cmd_data(&ball_ix)?, &cache, &h.deps).await?;
    let ball_comps = ball_resp
        .data
        .as_ref()
        .and_then(|d| d.components.as_ref())
        .ok_or("missing 8ball components")?;
    validate_v2_components(ball_comps)?;
    assert!(serde_json::to_string(ball_comps)?.contains("Will Nebulosa soar?"));

    // /fun banana renders card attachment (`banana.webp`).
    let banana_ix = make_command_interaction(100, alice, "fun", "banana", vec![]);
    let banana_resp =
        handle_fun_interaction(&banana_ix, cmd_data(&banana_ix)?, &cache, &h.deps).await?;
    let banana_data = banana_resp.data.as_ref().ok_or("missing banana data")?;
    assert_eq!(banana_data.attachments.as_ref().map(Vec::len), Some(1));
    let banana_comps = banana_data
        .components
        .as_ref()
        .ok_or("missing banana components")?;
    validate_v2_components(banana_comps)?;
    assert!(serde_json::to_string(banana_comps)?.contains("attachment://banana.webp"));

    // Verify strict 1% Dorada vs 99% normal pool separation via DeterministicRng + fallback.
    let dorada_fun = FunService::new(
        Arc::clone(&h.deps.guild_configs),
        Arc::clone(&h.deps.translator),
    )
    .with_renderer(Arc::new(MockCardRenderer::failing()))
    .with_rng(Arc::new(DeterministicRng::new(vec![0, 4, 10])));
    let dorada = dorada_fun.roll_banana(gid, "Alice").await?;
    assert_eq!(dorada.roll.variant, BananaVariant::Dorada);
    assert_eq!(dorada.roll.length_cm, 30);
    assert!(dorada.render_fallback);
    assert!(dorada.rendered_card.is_none());

    for pct in 1_u64..100 {
        let normal_fun = FunService::new(
            Arc::clone(&h.deps.guild_configs),
            Arc::clone(&h.deps.translator),
        )
        .with_rng(Arc::new(DeterministicRng::new(vec![pct, 2, 7])));
        let out = normal_fun.roll_banana(gid, "Alice").await?;
        assert!(!out.roll.variant.is_dorada());
        assert!((5..=25).contains(&out.roll.length_cm));
    }
    Ok(())
}

#[tokio::test]
async fn voice_state_tracker_tracks_join_move_leave_and_mutes()
-> Result<(), Box<dyn std::error::Error>> {
    let audit_channel = ChannelId::new(888)?;
    let gid = GuildId::new(100)?;
    let gateway = Arc::new(SpyGateway::default());
    let h = build_harness(Arc::new(MockCardRenderer::ok()), gateway)?;
    let mut cfg = GuildConfig::new(gid);
    cfg.locale = Locale::En;
    cfg.audit_log_channel_id = Some(audit_channel);
    h.guild_repo.upsert_guild_config(&cfg).await?;

    let tracker = VoiceStateTracker::new();
    let voice_join = VoiceStateUpdate(VoiceState {
        channel_id: Some(Id::new(401)),
        deaf: false,
        guild_id: Some(Id::new(100)),
        member: None,
        mute: false,
        self_deaf: false,
        self_mute: false,
        self_stream: false,
        self_video: false,
        session_id: "s1".to_owned(),
        suppress: false,
        user_id: Id::new(77),
        request_to_speak_timestamp: None,
    });
    let join_out = handle_voice_state_update(&voice_join, &tracker, &h.deps)
        .await?
        .ok_or("expected voice.join audit")?;
    assert_eq!(join_out.entry.kind, "voice.join");
    assert_eq!(join_out.dispatched_channel_id, Some(audit_channel));

    let mut voice_mute = voice_join.clone();
    voice_mute.self_mute = true;
    assert!(
        handle_voice_state_update(&voice_mute, &tracker, &h.deps)
            .await?
            .is_none()
    );

    let mut voice_move = voice_join.clone();
    voice_move.channel_id = Some(Id::new(402));
    let move_out = handle_voice_state_update(&voice_move, &tracker, &h.deps)
        .await?
        .ok_or("expected voice.move audit")?;
    assert_eq!(move_out.entry.kind, "voice.move");

    let mut voice_leave = voice_move;
    voice_leave.channel_id = None;
    let leave_out = handle_voice_state_update(&voice_leave, &tracker, &h.deps)
        .await?
        .ok_or("expected voice.leave audit")?;
    assert_eq!(leave_out.entry.kind, "voice.leave");
    assert_eq!(tracker.current_channel(gid, UserId::new(77)?).await, None);
    assert_eq!(
        tracker
            .apply_update(gid, UserId::new(88)?, Some(ChannelId::new(403)?))
            .await,
        VoiceTransition::Joined {
            channel_id: ChannelId::new(403)?
        }
    );
    Ok(())
}

#[tokio::test]
async fn channel_role_ban_and_watchdog_audit_pipeline_works()
-> Result<(), Box<dyn std::error::Error>> {
    let audit_channel = ChannelId::new(888)?;
    let gid = GuildId::new(100)?;
    let gateway = Arc::new(SpyGateway::default());
    let h = build_harness(Arc::new(MockCardRenderer::ok()), gateway)?;
    let mut cfg = GuildConfig::new(gid);
    cfg.locale = Locale::En;
    cfg.audit_log_channel_id = Some(audit_channel);
    h.guild_repo.upsert_guild_config(&cfg).await?;

    let ch: Channel = serde_json::from_value(serde_json::json!({
        "id": "501",
        "type": 0,
        "guild_id": "100",
        "name": "stellar-chat"
    }))?;
    let ch_out = handle_channel_audit_event(ChannelAuditEvent::Create(&ChannelCreate(ch)), &h.deps)
        .await?
        .ok_or("expected channel.create audit")?;
    assert_eq!(ch_out.entry.kind, "channel.create");

    let role_create = RoleCreate {
        guild_id: Id::new(100),
        role: make_role(301, "VIP", 5, Permissions::VIEW_CHANNEL),
    };
    let role_del = RoleDelete {
        guild_id: Id::new(100),
        role_id: Id::new(301),
    };
    assert_eq!(
        handle_role_audit_event(RoleAuditEvent::Create(&role_create), &h.deps)
            .await?
            .ok_or("expected role.create")?
            .entry
            .kind,
        "role.create"
    );
    assert_eq!(
        handle_role_audit_event(RoleAuditEvent::Delete(&role_del), &h.deps)
            .await?
            .ok_or("expected role.delete")?
            .entry
            .kind,
        "role.delete"
    );

    let ban_add = BanAdd {
        guild_id: Id::new(100),
        user: make_user(66, "Spammer", false),
    };
    assert_eq!(
        handle_ban_audit_event(BanAuditEvent::Add(&ban_add), &h.deps)
            .await?
            .ok_or("expected guild.ban_add")?
            .entry
            .kind,
        "guild.ban_add"
    );

    let watchdog = record_watchdog_alert(
        gid,
        "outbox_sync",
        "warn",
        "Supabase sync retry backoff active",
        None,
        &h.deps,
    )
    .await?
    .ok_or("expected watchdog.alert")?;
    assert_eq!(watchdog.entry.kind, "watchdog.alert");
    assert_eq!(h.audit_repo.list_audit_logs(gid, 20).await?.len(), 5);

    {
        let sent = h
            .gateway
            .messages
            .lock()
            .map_err(|e| AppError::Discord(e.to_string()))?;
        assert_eq!(sent.len(), 5);
        assert!(
            sent.iter()
                .all(|(g, c, _)| *g == gid && *c == audit_channel)
        );
    }
    Ok(())
}

#[tokio::test]
async fn audit_service_ignores_discord_send_failure_after_persist()
-> Result<(), Box<dyn std::error::Error>> {
    let audit_channel = ChannelId::new(888)?;
    let gid = GuildId::new(100)?;
    let failing_gw = Arc::new(SpyGateway {
        fail_channel_send: true,
        ..SpyGateway::default()
    });
    let h = build_harness(Arc::new(MockCardRenderer::ok()), failing_gw.clone())?;
    let mut cfg = GuildConfig::new(gid);
    cfg.locale = Locale::En;
    cfg.audit_log_channel_id = Some(audit_channel);
    h.guild_repo.upsert_guild_config(&cfg).await?;

    let audit_service = AuditService::new(
        Arc::clone(&h.deps.guild_configs),
        Arc::clone(&h.audit_repo) as Arc<dyn AuditLogRepo>,
        Arc::clone(&h.deps.translator),
    )
    .with_gateway(failing_gw);
    let non_fatal = audit_service
        .record_event(AuditEventInput {
            guild_id: gid,
            kind: "watchdog.alert".to_owned(),
            actor_id: None,
            target_user_id: None,
            channel_id: None,
            summary: "Render semaphore saturated".to_owned(),
            details_json: None,
        })
        .await?;
    assert!(non_fatal.dispatched_channel_id.is_none());
    assert!(non_fatal.dispatch_error.is_some());
    assert_eq!(h.audit_repo.list_audit_logs(gid, 20).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn message_audit_pipeline_handles_update_delete_and_bulk_metadata_only()
-> Result<(), Box<dyn std::error::Error>> {
    let audit_channel = ChannelId::new(888)?;
    let gid = GuildId::new(100)?;
    let gateway = Arc::new(SpyGateway::default());
    let h = build_harness(Arc::new(MockCardRenderer::ok()), gateway)?;
    let mut cfg = GuildConfig::new(gid);
    cfg.locale = Locale::En;
    cfg.audit_log_channel_id = Some(audit_channel);
    h.guild_repo.upsert_guild_config(&cfg).await?;

    // 1) Human MessageUpdate emits metadata-only `message.update` without logging body text.
    let human_msg = make_text_message(
        "9006",
        "700",
        "2",
        false,
        "sensitive-body-never-logged",
        &[],
    )?;
    let upd_out = handle_message_audit_event(
        MessageAuditEvent::Update(&MessageUpdate(human_msg)),
        &h.deps,
    )
    .await?
    .ok_or("expected message.update audit")?;
    assert_eq!(upd_out.entry.kind, "message.update");
    assert_eq!(upd_out.entry.actor_id, Some(UserId::new(2)?));
    assert_eq!(upd_out.entry.channel_id, Some(ChannelId::new(700)?));
    assert_eq!(upd_out.dispatched_channel_id, Some(audit_channel));
    assert!(
        !upd_out
            .entry
            .summary
            .contains("sensitive-body-never-logged")
    );
    let upd_details = upd_out
        .entry
        .details_json
        .as_deref()
        .ok_or("missing message.update details_json")?;
    assert!(!upd_details.contains("sensitive-body-never-logged"));
    assert!(upd_details.contains("\"message_id\":9006"));
    assert!(upd_details.contains("\"channel_id\":700"));
    assert!(upd_details.contains("\"author_id\":2"));

    // 2) MessageDelete emits `message.delete`.
    let guild_del = MessageDelete {
        channel_id: Id::new(700),
        guild_id: Some(Id::new(100)),
        id: Id::new(9007),
    };
    let del_out = handle_message_audit_event(MessageAuditEvent::Delete(&guild_del), &h.deps)
        .await?
        .ok_or("expected message.delete audit")?;
    assert_eq!(del_out.entry.kind, "message.delete");
    assert_eq!(del_out.entry.actor_id, None);
    assert_eq!(del_out.entry.channel_id, Some(ChannelId::new(700)?));
    assert_eq!(del_out.dispatched_channel_id, Some(audit_channel));
    let del_details = del_out
        .entry
        .details_json
        .as_deref()
        .ok_or("missing message.delete details_json")?;
    assert!(del_details.contains("\"message_id\":9007"));
    assert!(del_details.contains("\"channel_id\":700"));

    // 3) MessageDeleteBulk emits `message.delete_bulk` with ID count.
    let guild_bulk = MessageDeleteBulk {
        channel_id: Id::new(700),
        guild_id: Some(Id::new(100)),
        ids: vec![Id::new(9008), Id::new(9009), Id::new(9010)],
    };
    let bulk_out = handle_message_audit_event(MessageAuditEvent::DeleteBulk(&guild_bulk), &h.deps)
        .await?
        .ok_or("expected message.delete_bulk audit")?;
    assert_eq!(bulk_out.entry.kind, "message.delete_bulk");
    assert_eq!(bulk_out.entry.actor_id, None);
    assert_eq!(bulk_out.entry.channel_id, Some(ChannelId::new(700)?));
    assert_eq!(bulk_out.dispatched_channel_id, Some(audit_channel));
    let bulk_details = bulk_out
        .entry
        .details_json
        .as_deref()
        .ok_or("missing message.delete_bulk details_json")?;
    assert!(bulk_details.contains("\"message_count\":3"));
    assert!(bulk_details.contains("\"channel_id\":700"));

    assert_eq!(h.audit_repo.list_audit_logs(gid, 20).await?.len(), 3);
    let sent = h
        .gateway
        .messages
        .lock()
        .map_err(|e| AppError::Discord(e.to_string()))?;
    assert_eq!(sent.len(), 3);
    assert!(sent.iter().all(|(g, c, body)| *g == gid
        && *c == audit_channel
        && !body.contains("sensitive-body-never-logged")));
    Ok(())
}

#[tokio::test]
async fn message_audit_pipeline_skips_dms_bots_and_survives_send_failure()
-> Result<(), Box<dyn std::error::Error>> {
    let audit_channel = ChannelId::new(888)?;
    let gid = GuildId::new(100)?;
    let failing_gw = Arc::new(SpyGateway {
        fail_channel_send: true,
        ..SpyGateway::default()
    });
    let h = build_harness(Arc::new(MockCardRenderer::ok()), failing_gw)?;
    let mut cfg = GuildConfig::new(gid);
    cfg.locale = Locale::En;
    cfg.audit_log_channel_id = Some(audit_channel);
    h.guild_repo.upsert_guild_config(&cfg).await?;

    // 1) DM events (guild_id == None) are skipped cleanly across all three variants.
    let mut dm_msg = make_text_message("9001", "700", "2", false, "dm secret body", &[])?;
    dm_msg.guild_id = None;
    assert!(
        handle_message_audit_event(MessageAuditEvent::Update(&MessageUpdate(dm_msg)), &h.deps)
            .await?
            .is_none()
    );
    let dm_del = MessageDelete {
        channel_id: Id::new(700),
        guild_id: None,
        id: Id::new(9002),
    };
    assert!(
        handle_message_audit_event(MessageAuditEvent::Delete(&dm_del), &h.deps)
            .await?
            .is_none()
    );
    let dm_bulk = MessageDeleteBulk {
        channel_id: Id::new(700),
        guild_id: None,
        ids: vec![Id::new(9003), Id::new(9004)],
    };
    assert!(
        handle_message_audit_event(MessageAuditEvent::DeleteBulk(&dm_bulk), &h.deps)
            .await?
            .is_none()
    );

    // 2) Bot-authored MessageUpdate is ignored cleanly.
    let bot_msg = make_text_message("9005", "700", "50", true, "bot edited text", &[])?;
    assert!(
        handle_message_audit_event(MessageAuditEvent::Update(&MessageUpdate(bot_msg)), &h.deps)
            .await?
            .is_none()
    );
    assert_eq!(
        h.audit_repo.list_audit_logs(gid, 20).await?,
        Vec::<AuditLogEntry>::new()
    );

    // 3) Discord channel send failure remains non-fatal after local AuditLogRepo persistence.
    let guild_del = MessageDelete {
        channel_id: Id::new(700),
        guild_id: Some(Id::new(100)),
        id: Id::new(9007),
    };
    let non_fatal = handle_message_audit_event(MessageAuditEvent::Delete(&guild_del), &h.deps)
        .await?
        .ok_or("expected non-fatal message.delete audit")?;
    assert!(non_fatal.dispatched_channel_id.is_none());
    assert!(non_fatal.dispatch_error.is_some());
    assert_eq!(h.audit_repo.list_audit_logs(gid, 20).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn fun_8ball_suppresses_mentions_and_escapes_markdown_triggers()
-> Result<(), Box<dyn std::error::Error>> {
    let h = build_harness(
        Arc::new(MockCardRenderer::ok()),
        Arc::new(SpyGateway::default()),
    )?;
    let cache = seed_cache();
    let gid = GuildId::new(100)?;
    let mut cfg = GuildConfig::new(gid);
    cfg.locale = Locale::En;
    h.guild_repo.upsert_guild_config(&cfg).await?;

    let alice = make_user(1, "Alice", false);
    let malicious = "@everyone @here <@&123456> **bold** `code`\n## fake heading";
    let ball_ix = make_command_interaction(
        100,
        alice,
        "fun",
        "8ball",
        vec![CommandDataOption {
            name: "question".to_owned(),
            value: CommandOptionValue::String(malicious.to_owned()),
        }],
    );
    let resp = handle_fun_interaction(&ball_ix, cmd_data(&ball_ix)?, &cache, &h.deps).await?;
    let data = resp.data.as_ref().ok_or("missing 8ball response data")?;
    assert_eq!(
        data.allowed_mentions
            .as_ref()
            .map(|am| (am.parse.as_slice(), am.replied_user)),
        Some((&[][..], false))
    );
    let comps = data.components.as_ref().ok_or("missing 8ball components")?;
    validate_v2_components(comps)?;
    let json = serde_json::to_string(comps)?;
    assert!(!json.contains("@everyone"));
    assert!(!json.contains("@here"));
    assert!(!json.contains("<@&123456>"));
    assert!(!json.contains("\\n## fake heading"));
    assert!(json.contains(r"\\*\\*bold\\*\\*"));
    assert!(json.contains(r"\\`code\\`"));
    Ok(())
}
