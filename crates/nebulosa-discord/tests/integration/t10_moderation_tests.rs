//! Integration tests for T10 (`S5`): `/mod` command schema, duration parsing,
//! Turso + Outbox atomic persistence, RBAC + target hierarchy guards, auto-escalation,
//! channel locking, infraction logs, Components V2 validation, and expiry reaper.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nebulosa_app::{
    AppError, AuditLogEntry, AuditLogRepo, BoxFuture, CardFormat, CardRenderPort,
    CardRenderRequest, DiscordGatewayPort, GuildConfigRepo, GuildConfigService, HelpCatalog,
    ModerationRepo, NebulosaCaches, RenderedCard, StoragePort, TicketChannelPort, Translator,
};
use nebulosa_discord::commands::moderation::{
    create_command, format_duration_human, handle_interaction, parse_duration_secs,
    spawn_expiry_reaper,
};
use nebulosa_discord::{
    BotDependencies, build_ephemeral_error_response, default_cache, validate_v2_components,
};
use nebulosa_domain::{
    ChannelId, GuildConfig, GuildId, Infraction, InfractionId, InfractionKind, Locale, MessageId,
    RoleId, UserId, WarnThresholds,
};
use tokio::sync::{Notify, watch};
use twilight_cache_inmemory::DefaultInMemoryCache;
use twilight_model::application::command::CommandOptionType;
use twilight_model::application::interaction::application_command::{
    CommandData, CommandDataOption, CommandOptionValue,
};
use twilight_model::application::interaction::{
    Interaction, InteractionData, InteractionDataResolved, InteractionMember, InteractionType,
};
use twilight_model::channel::message::MessageFlags;
use twilight_model::channel::message::component::Component;
use twilight_model::gateway::payload::incoming::{GuildCreate, Ready};
use twilight_model::guild::{
    AfkTimeout, DefaultMessageNotificationLevel, ExplicitContentFilter, Guild, Member, MemberFlags,
    MfaLevel, NSFWLevel, PartialMember, Permissions, PremiumTier, Role, RoleColors, RoleFlags,
    SystemChannelFlags, VerificationLevel,
};
use twilight_model::http::interaction::InteractionResponse;
use twilight_model::id::Id;
use twilight_model::id::marker::RoleMarker;
use twilight_model::oauth::{ApplicationFlags, ApplicationIntegrationMap, PartialApplication};
use twilight_model::user::{CurrentUser, User, UserFlags};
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
struct SpyDiscordPorts {
    events: Mutex<Vec<String>>,
    fail_ban_users: Mutex<HashSet<UserId>>,
    fail_unban_users: Mutex<HashSet<UserId>>,
    unban_notify: Arc<Notify>,
    unban_count: AtomicUsize,
}

impl SpyDiscordPorts {
    fn push_event(&self, event: String) -> Result<(), AppError> {
        let mut guard = self
            .events
            .lock()
            .map_err(|e| AppError::Discord(e.to_string()))?;
        guard.push(event);
        Ok(())
    }

    fn events(&self) -> Result<Vec<String>, AppError> {
        let guard = self
            .events
            .lock()
            .map_err(|e| AppError::Discord(e.to_string()))?;
        Ok(guard.clone())
    }

    fn set_fail_ban(&self, user_id: UserId, fail: bool) -> Result<(), AppError> {
        let mut guard = self
            .fail_ban_users
            .lock()
            .map_err(|e| AppError::Discord(e.to_string()))?;
        if fail {
            guard.insert(user_id);
        } else {
            guard.remove(&user_id);
        }
        Ok(())
    }

    fn set_fail_unban(&self, user_id: UserId, fail: bool) -> Result<(), AppError> {
        let mut guard = self
            .fail_unban_users
            .lock()
            .map_err(|e| AppError::Discord(e.to_string()))?;
        if fail {
            guard.insert(user_id);
        } else {
            guard.remove(&user_id);
        }
        Ok(())
    }
}

impl DiscordGatewayPort for SpyDiscordPorts {
    fn send_channel_message<'a>(
        &'a self,
        _guild_id: GuildId,
        _channel_id: ChannelId,
        _text: &'a str,
    ) -> BoxFuture<'a, Result<MessageId, AppError>> {
        Box::pin(async { Ok(MessageId::new(1)?) })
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
        guild_id: GuildId,
        user_id: UserId,
        duration_secs: u64,
        _reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            self.push_event(format!("timeout:{guild_id}:{user_id}:{duration_secs}"))?;
            Ok(())
        })
    }

    fn remove_timeout<'a>(
        &'a self,
        guild_id: GuildId,
        user_id: UserId,
        _reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            self.push_event(format!("unmute:{guild_id}:{user_id}"))?;
            Ok(())
        })
    }

    fn kick_member<'a>(
        &'a self,
        guild_id: GuildId,
        user_id: UserId,
        _reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            self.push_event(format!("kick:{guild_id}:{user_id}"))?;
            Ok(())
        })
    }

    fn ban_member<'a>(
        &'a self,
        guild_id: GuildId,
        user_id: UserId,
        delete_message_seconds: u32,
        _reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            self.push_event(format!("ban:{guild_id}:{user_id}:{delete_message_seconds}"))?;
            let fail = self
                .fail_ban_users
                .lock()
                .map_err(|e| AppError::Discord(e.to_string()))?
                .contains(&user_id);
            if fail {
                return Err(AppError::Discord("ban failed".to_owned()));
            }
            Ok(())
        })
    }

    fn unban_member<'a>(
        &'a self,
        guild_id: GuildId,
        user_id: UserId,
        _reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            self.push_event(format!("unban:{guild_id}:{user_id}"))?;
            let fail = self
                .fail_unban_users
                .lock()
                .map_err(|e| AppError::Discord(e.to_string()))?
                .contains(&user_id);
            if fail {
                return Err(AppError::Discord("unban failed".to_owned()));
            }
            self.unban_count.fetch_add(1, Ordering::SeqCst);
            self.unban_notify.notify_waiters();
            Ok(())
        })
    }

    fn sync_member_roles<'a>(
        &'a self,
        _guild_id: GuildId,
        _user_id: UserId,
        _add_roles: &'a [RoleId],
        _remove_roles: &'a [RoleId],
        _reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async { Ok(()) })
    }
}

impl TicketChannelPort for SpyDiscordPorts {
    fn set_channel_locked<'a>(
        &'a self,
        guild_id: GuildId,
        channel_id: ChannelId,
        locked: bool,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            self.push_event(format!("lock:{guild_id}:{channel_id}:{locked}:{reason}"))?;
            Ok(())
        })
    }

    fn create_ticket_channel<'a>(
        &'a self,
        _params: nebulosa_app::CreateTicketChannelParams<'a>,
    ) -> BoxFuture<'a, Result<ChannelId, AppError>> {
        Box::pin(async { Err(AppError::Discord("unused".to_owned())) })
    }

    fn delete_channel<'a>(
        &'a self,
        _channel_id: ChannelId,
        _reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async { Ok(()) })
    }

    fn channel_exists(&self, _channel_id: ChannelId) -> BoxFuture<'_, Result<bool, AppError>> {
        Box::pin(async { Ok(true) })
    }

    fn fetch_recent_messages(
        &self,
        _channel_id: ChannelId,
        _limit: u16,
    ) -> BoxFuture<'_, Result<Vec<nebulosa_app::ArchivedMessage>, AppError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

#[derive(Default)]
struct InMemoryModerationStore {
    configs: Mutex<HashMap<GuildId, GuildConfig>>,
    infractions: Mutex<Vec<Infraction>>,
    audits: Mutex<Vec<AuditLogEntry>>,
}

impl GuildConfigRepo for InMemoryModerationStore {
    fn get_guild_config(
        &self,
        guild_id: GuildId,
    ) -> BoxFuture<'_, Result<Option<GuildConfig>, AppError>> {
        Box::pin(async move {
            let guard = self
                .configs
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
                .configs
                .lock()
                .map_err(|e| AppError::Storage(e.to_string()))?;
            guard.insert(config.guild_id, config.clone());
            Ok(())
        })
    }
}

impl ModerationRepo for InMemoryModerationStore {
    fn record_infraction<'a>(
        &'a self,
        infraction: &'a Infraction,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let mut guard = self
                .infractions
                .lock()
                .map_err(|e| AppError::Storage(e.to_string()))?;
            if guard.iter().any(|existing| {
                existing.guild_id == infraction.guild_id && existing.id == infraction.id
            }) {
                return Err(AppError::Storage("duplicate infraction id".to_owned()));
            }
            guard.push(infraction.clone());
            Ok(())
        })
    }

    fn get_infraction(
        &self,
        guild_id: GuildId,
        infraction_id: InfractionId,
    ) -> BoxFuture<'_, Result<Option<Infraction>, AppError>> {
        Box::pin(async move {
            let guard = self
                .infractions
                .lock()
                .map_err(|e| AppError::Storage(e.to_string()))?;
            Ok(guard
                .iter()
                .find(|i| i.guild_id == guild_id && i.id == infraction_id)
                .cloned())
        })
    }

    fn list_infractions(
        &self,
        guild_id: GuildId,
        target_user_id: Option<UserId>,
        kind: Option<InfractionKind>,
        after_epoch_ms: Option<i64>,
    ) -> BoxFuture<'_, Result<Vec<Infraction>, AppError>> {
        Box::pin(async move {
            let guard = self
                .infractions
                .lock()
                .map_err(|e| AppError::Storage(e.to_string()))?;
            let mut out: Vec<Infraction> = guard
                .iter()
                .filter(|i| {
                    i.guild_id == guild_id
                        && target_user_id.is_none_or(|u| i.target_user_id == u)
                        && kind.is_none_or(|k| i.kind == k)
                        && after_epoch_ms.is_none_or(|after| i.created_at_epoch_ms > after)
                })
                .cloned()
                .collect();
            out.sort_by(|a, b| {
                b.created_at_epoch_ms
                    .cmp(&a.created_at_epoch_ms)
                    .then_with(|| b.id.cmp(&a.id))
            });
            Ok(out)
        })
    }

    fn update_infraction<'a>(
        &'a self,
        infraction: &'a Infraction,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let mut guard = self
                .infractions
                .lock()
                .map_err(|e| AppError::Storage(e.to_string()))?;
            let slot = guard
                .iter_mut()
                .find(|i| i.guild_id == infraction.guild_id && i.id == infraction.id)
                .ok_or_else(|| AppError::Storage("infraction not found".to_owned()))?;
            *slot = infraction.clone();
            Ok(())
        })
    }

    fn list_expired_active(
        &self,
        now_ms: i64,
        limit: u32,
    ) -> BoxFuture<'_, Result<Vec<Infraction>, AppError>> {
        Box::pin(async move {
            let guard = self
                .infractions
                .lock()
                .map_err(|e| AppError::Storage(e.to_string()))?;
            let mut out: Vec<Infraction> = guard
                .iter()
                .filter(|i| i.is_expired_at(now_ms))
                .cloned()
                .collect();
            out.sort_by_key(|i| (i.expires_at_epoch_ms, i.guild_id, i.id));
            out.truncate(limit as usize);
            Ok(out)
        })
    }
}

impl AuditLogRepo for InMemoryModerationStore {
    fn record_audit_log<'a>(
        &'a self,
        entry: &'a AuditLogEntry,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let mut guard = self
                .audits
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
                .audits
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

struct TestDeps {
    deps: BotDependencies,
    db: Arc<InMemoryModerationStore>,
    ports: Arc<SpyDiscordPorts>,
}

fn build_test_deps() -> Result<TestDeps, Box<dyn std::error::Error>> {
    let db = Arc::new(InMemoryModerationStore::default());
    let ports = Arc::new(SpyDiscordPorts::default());
    let caches = NebulosaCaches::new(64, 64);
    let translator = Arc::new(Translator::new()?);
    let guild_configs = Arc::new(GuildConfigService::new(
        Arc::clone(&db) as Arc<dyn GuildConfigRepo>,
        caches.clone(),
    ));
    let deps = BotDependencies::new(
        guild_configs,
        Arc::new(HelpCatalog::standard()),
        translator,
        caches,
        Arc::new(StubStorage),
        Arc::new(StubRenderer),
    )
    .with_moderation_repo(Arc::clone(&db) as Arc<dyn ModerationRepo>)
    .with_audit_repo(Arc::clone(&db) as Arc<dyn AuditLogRepo>)
    .with_gateway(Arc::clone(&ports) as Arc<dyn DiscordGatewayPort>)
    .with_channel_admin(Arc::clone(&ports) as Arc<dyn TicketChannelPort>);
    Ok(TestDeps { deps, db, ports })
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

fn make_member(user: User, roles: Vec<Id<RoleMarker>>) -> Member {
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

fn build_test_guild() -> Guild {
    Guild {
        afk_channel_id: None,
        afk_timeout: AfkTimeout::FIVE_MINUTES,
        application_id: None,
        approximate_member_count: Some(10),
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
        member_count: Some(10),
        members: vec![
            make_member(make_user(1, "Owner", false), vec![]),
            make_member(make_user(2, "StarMod", false), vec![Id::new(102)]),
            make_member(make_user(4, "TargetMember", false), vec![Id::new(101)]),
            make_member(make_user(5, "HighMember", false), vec![Id::new(103)]),
            make_member(make_user(6, "BossMember", false), vec![Id::new(105)]),
            make_member(make_user(888, "HelperBot", true), vec![Id::new(101)]),
            make_member(make_user(999, "Nebulosa", true), vec![Id::new(104)]),
        ],
        mfa_level: MfaLevel::None,
        name: "Nebulosa Test Guild".to_owned(),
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
        roles: vec![
            make_role(
                100,
                "@everyone",
                0,
                Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
            ),
            make_role(101, "Member", 5, Permissions::empty()),
            make_role(102, "Moderator", 20, Permissions::MODERATE_MEMBERS),
            make_role(103, "Senior", 25, Permissions::empty()),
            make_role(104, "NebulosaBot", 50, Permissions::ADMINISTRATOR),
            make_role(105, "Founder", 80, Permissions::ADMINISTRATOR),
        ],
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
    }
}

fn seed_cache() -> DefaultInMemoryCache {
    let cache = default_cache();
    cache.update(&GuildCreate::Available(build_test_guild()));
    cache.update(&Ready {
        application: PartialApplication {
            flags: ApplicationFlags::empty(),
            id: Id::new(555),
        },
        guilds: Vec::new(),
        resume_gateway_url: String::new(),
        session_id: String::new(),
        shard: None,
        user: CurrentUser {
            accent_color: None,
            avatar: None,
            banner: None,
            bot: true,
            discriminator: 0,
            email: None,
            flags: None,
            global_name: Some("Nebulosa".to_owned()),
            id: Id::new(999),
            locale: None,
            mfa_enabled: false,
            name: "Nebulosa".to_owned(),
            premium_type: None,
            public_flags: None,
            verified: Some(true),
        },
        version: 10,
    });
    cache
}

fn resolved_user_entry(user: User, roles: Option<Vec<u64>>) -> InteractionDataResolved {
    let uid = user.id;
    let mut users = HashMap::new();
    users.insert(uid, user);
    let mut members = HashMap::new();
    if let Some(role_ids) = roles {
        members.insert(
            uid,
            InteractionMember {
                avatar: None,
                avatar_decoration_data: None,
                banner: None,
                communication_disabled_until: None,
                flags: MemberFlags::empty(),
                joined_at: Timestamp::from_secs(1_700_000_000).ok(),
                nick: None,
                pending: false,
                permissions: Permissions::empty(),
                premium_since: None,
                roles: role_ids.into_iter().map(Id::new).collect(),
            },
        );
    }
    InteractionDataResolved {
        attachments: HashMap::new(),
        channels: HashMap::new(),
        members,
        messages: HashMap::new(),
        roles: HashMap::new(),
        users,
    }
}

fn make_mod_interaction(
    actor_id: u64,
    actor_roles: Vec<u64>,
    subcommand: &str,
    sub_options: Vec<CommandDataOption>,
    resolved: Option<InteractionDataResolved>,
) -> (Interaction, CommandData) {
    let cmd_data = CommandData {
        guild_id: Some(Id::new(100)),
        id: Id::new(777),
        kind: twilight_model::application::command::CommandType::ChatInput,
        name: "mod".to_owned(),
        options: vec![CommandDataOption {
            name: subcommand.to_owned(),
            value: CommandOptionValue::SubCommand(sub_options),
        }],
        resolved,
        target_id: None,
    };
    let ix = Interaction {
        app_permissions: Some(Permissions::ADMINISTRATOR),
        application_id: Id::new(555),
        attachment_size_limit: 0,
        authorizing_integration_owners: ApplicationIntegrationMap {
            guild: None,
            user: None,
        },
        channel: None,
        #[allow(deprecated)]
        channel_id: Some(Id::new(200)),
        context: None,
        data: Some(InteractionData::ApplicationCommand(Box::new(
            cmd_data.clone(),
        ))),
        entitlements: Vec::new(),
        guild: None,
        guild_id: Some(Id::new(100)),
        guild_locale: Some("en-US".to_owned()),
        id: Id::new(888),
        kind: InteractionType::ApplicationCommand,
        locale: Some("en-US".to_owned()),
        member: Some(PartialMember {
            avatar: None,
            avatar_decoration_data: None,
            banner: None,
            communication_disabled_until: None,
            deaf: false,
            flags: MemberFlags::empty(),
            joined_at: None,
            mute: false,
            nick: None,
            permissions: None,
            premium_since: None,
            roles: actor_roles.into_iter().map(Id::new).collect(),
            user: Some(make_user(actor_id, &format!("Actor{actor_id}"), false)),
        }),
        message: None,
        token: "tok".to_owned(),
        user: None,
    };
    (ix, cmd_data)
}

fn assert_valid_v2(
    resp: &InteractionResponse,
    expected_ephemeral: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    let data = resp
        .data
        .as_ref()
        .ok_or("missing interaction response data")?;
    assert!(data.content.is_none());
    assert!(data.embeds.is_none());
    let flags = data.flags.ok_or("missing flags")?;
    assert!(flags.contains(MessageFlags::IS_COMPONENTS_V2));
    assert_eq!(flags.contains(MessageFlags::EPHEMERAL), expected_ephemeral);
    let comps: &[Component] = data.components.as_deref().ok_or("missing components")?;
    validate_v2_components(comps)?;
    Ok(serde_json::to_string(comps)?)
}

fn user_opt(name: &str, user_id: u64) -> CommandDataOption {
    CommandDataOption {
        name: name.to_owned(),
        value: CommandOptionValue::User(Id::new(user_id)),
    }
}

fn str_opt(name: &str, value: &str) -> CommandDataOption {
    CommandDataOption {
        name: name.to_owned(),
        value: CommandOptionValue::String(value.to_owned()),
    }
}

fn int_opt(name: &str, value: i64) -> CommandDataOption {
    CommandDataOption {
        name: name.to_owned(),
        value: CommandOptionValue::Integer(value),
    }
}

#[test]
fn mod_command_schema_defines_default_perms_localizations_and_all_eleven_subcommands()
-> Result<(), Box<dyn std::error::Error>> {
    let cmd = create_command();
    assert_eq!(cmd.name, "mod");
    assert_eq!(
        cmd.default_member_permissions,
        Some(Permissions::MODERATE_MEMBERS | Permissions::KICK_MEMBERS | Permissions::BAN_MEMBERS)
    );
    let locs = cmd
        .description_localizations
        .as_ref()
        .ok_or("missing description localizations")?;
    for tag in ["es-ES", "es-419", "ja", "zh-CN"] {
        assert!(
            locs.contains_key(tag),
            "missing desc localization for {tag}"
        );
    }

    let sub_names: Vec<&str> = cmd
        .options
        .iter()
        .filter(|o| o.kind == CommandOptionType::SubCommand)
        .map(|o| o.name.as_str())
        .collect();
    assert_eq!(
        sub_names,
        vec![
            "warn", "unwarn", "mute", "unmute", "kick", "ban", "tempban", "unban", "lock",
            "unlock", "logs"
        ]
    );
    Ok(())
}

#[test]
fn flexible_duration_parsing_and_formatting_cover_units_and_bounds()
-> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(parse_duration_secs("30s")?, 30);
    assert_eq!(parse_duration_secs("10m")?, 600);
    assert_eq!(parse_duration_secs("2h")?, 7_200);
    assert_eq!(parse_duration_secs("7d")?, 604_800);
    assert_eq!(parse_duration_secs("1w")?, 604_800);
    assert_eq!(parse_duration_secs(" 1h 30m 15s ")?, 5_415);
    assert_eq!(parse_duration_secs("2D4H")?, 187_200);
    assert_eq!(format_duration_human(2_419_200), "28d");
    assert_eq!(format_duration_human(5_415), "1h 30m 15s");

    for bad in ["", "  ", "0s", "30", "-5m", "10y", "9999999999999999999d"] {
        assert!(
            parse_duration_secs(bad).is_err(),
            "expected error for `{bad}`"
        );
    }
    Ok(())
}

#[tokio::test]
async fn warn_rbac_and_target_guards_block_unauthorized_self_bots_and_hierarchy()
-> Result<(), Box<dyn std::error::Error>> {
    let t = build_test_deps()?;
    let cache = seed_cache();
    let gid = GuildId::new(100)?;
    let mut cfg = GuildConfig::new(gid);
    cfg.locale = Locale::Es;
    cfg.moderator_role_id = Some(RoleId::new(102)?);
    t.db.upsert_guild_config(&cfg).await?;

    let target_resolved = resolved_user_entry(make_user(4, "TargetMember", false), Some(vec![101]));
    let (denied_ix, denied_cmd) = make_mod_interaction(
        4,
        vec![101],
        "warn",
        vec![user_opt("user", 4), str_opt("reason", "self")],
        Some(target_resolved),
    );
    let denied_err = handle_interaction(&denied_ix, &denied_cmd, &cache, &t.deps)
        .await
        .err()
        .ok_or("expected permission denied")?;
    let denied_resp = build_ephemeral_error_response(&denied_err, Locale::Es, &t.deps.translator);
    let denied_json = assert_valid_v2(&denied_resp, true)?;
    assert!(denied_json.contains("moderation.warn"));

    for (uid, roles, is_bot) in [
        (2_u64, vec![102], false),  // self-moderation
        (999_u64, vec![104], true), // bot itself
        (888_u64, vec![101], true), // another bot
        (1_u64, vec![], false),     // guild owner
        (5_u64, vec![103], false),  // higher role than moderator (25 >= 20)
    ] {
        let u = make_user(uid, &format!("Blocked{uid}"), is_bot);
        let (ix, cmd) = make_mod_interaction(
            2,
            vec![102],
            "warn",
            vec![user_opt("user", uid), str_opt("reason", "test")],
            Some(resolved_user_entry(u, Some(roles))),
        );
        let resp = handle_interaction(&ix, &cmd, &cache, &t.deps).await?;
        let json = assert_valid_v2(&resp, true)?;
        assert!(json.contains("No se puede moderar"));
    }
    Ok(())
}

#[tokio::test]
async fn warn_unwarn_and_auto_escalation_persist_and_render_v2()
-> Result<(), Box<dyn std::error::Error>> {
    let t = build_test_deps()?;
    let cache = seed_cache();
    let gid = GuildId::new(100)?;
    let mut cfg = GuildConfig::new(gid);
    cfg.locale = Locale::Es;
    cfg.moderator_role_id = Some(RoleId::new(102)?);
    cfg.warn_thresholds = WarnThresholds {
        mute_at: Some(2),
        mute_duration_secs: 900,
        kick_at: Some(3),
        ban_at: Some(4),
    };
    t.db.upsert_guild_config(&cfg).await?;

    let target_resolved = resolved_user_entry(make_user(4, "TargetMember", false), Some(vec![101]));

    let (w1_ix, w1_cmd) = make_mod_interaction(
        2,
        vec![102],
        "warn",
        vec![user_opt("user", 4), str_opt("reason", "Spam")],
        Some(target_resolved.clone()),
    );
    let w1_json = assert_valid_v2(
        &handle_interaction(&w1_ix, &w1_cmd, &cache, &t.deps).await?,
        false,
    )?;
    assert!(w1_json.contains("#1"));

    let (w2_ix, w2_cmd) = make_mod_interaction(
        2,
        vec![102],
        "warn",
        vec![user_opt("user", 4), str_opt("reason", "Flood")],
        Some(target_resolved.clone()),
    );
    let w2_json = assert_valid_v2(
        &handle_interaction(&w2_ix, &w2_cmd, &cache, &t.deps).await?,
        false,
    )?;
    assert!(w2_json.contains("#2"));
    assert!(w2_json.contains("mute (15m)"));
    assert!(t.ports.events()?.iter().any(|e| e == "timeout:100:4:900"));

    let (uw_ix, uw_cmd) = make_mod_interaction(
        2,
        vec![102],
        "unwarn",
        vec![user_opt("user", 4)],
        Some(target_resolved.clone()),
    );
    let uw_json = assert_valid_v2(
        &handle_interaction(&uw_ix, &uw_cmd, &cache, &t.deps).await?,
        false,
    )?;
    assert!(uw_json.contains(": 1."));

    let _ = assert_valid_v2(
        &handle_interaction(&uw_ix, &uw_cmd, &cache, &t.deps).await?,
        false,
    )?;
    let no_warn_json = assert_valid_v2(
        &handle_interaction(&uw_ix, &uw_cmd, &cache, &t.deps).await?,
        true,
    )?;
    assert!(no_warn_json.contains("warn"));

    for reason in ["w1", "w2", "w3", "w4"] {
        let (ix, cmd) = make_mod_interaction(
            2,
            vec![102],
            "warn",
            vec![user_opt("user", 4), str_opt("reason", reason)],
            Some(target_resolved.clone()),
        );
        let _ = assert_valid_v2(
            &handle_interaction(&ix, &cmd, &cache, &t.deps).await?,
            false,
        )?;
    }
    let events = t.ports.events()?;
    assert!(events.iter().any(|e| e == "kick:100:4"));
    assert!(events.iter().any(|e| e == "ban:100:4:0"));

    let audits = t.db.list_audit_logs(gid, 50).await?;
    assert!(audits.iter().any(|a| a.kind == "mod.warn"));
    assert!(audits.iter().any(|a| a.kind == "mod.warn_escalation"));
    assert!(audits.iter().any(|a| a.kind == "mod.unwarn"));
    Ok(())
}

#[tokio::test]
async fn mute_cap_unmute_kick_and_ban_commands_enforce_invariants()
-> Result<(), Box<dyn std::error::Error>> {
    let t = build_test_deps()?;
    let cache = seed_cache();
    let gid = GuildId::new(100)?;
    let mut cfg = GuildConfig::new(gid);
    cfg.locale = Locale::En;
    cfg.moderator_role_id = Some(RoleId::new(102)?);
    t.db.upsert_guild_config(&cfg).await?;

    let target_resolved = resolved_user_entry(make_user(4, "TargetMember", false), Some(vec![101]));

    let (mute_ix, mute_cmd) = make_mod_interaction(
        2,
        vec![102],
        "mute",
        vec![
            user_opt("user", 4),
            str_opt("duration", "30d"),
            str_opt("reason", "Long timeout"),
        ],
        Some(target_resolved.clone()),
    );
    let mute_json = assert_valid_v2(
        &handle_interaction(&mute_ix, &mute_cmd, &cache, &t.deps).await?,
        false,
    )?;
    assert!(mute_json.contains("28d"));
    assert!(
        t.ports
            .events()?
            .iter()
            .any(|e| e == "timeout:100:4:2419200")
    );

    let (unmute_ix, unmute_cmd) = make_mod_interaction(
        2,
        vec![102],
        "unmute",
        vec![user_opt("user", 4)],
        Some(target_resolved.clone()),
    );
    let _ = assert_valid_v2(
        &handle_interaction(&unmute_ix, &unmute_cmd, &cache, &t.deps).await?,
        false,
    )?;
    let mutes =
        t.db.list_infractions(gid, Some(UserId::new(4)?), Some(InfractionKind::Mute), None)
            .await?;
    assert_eq!(mutes.len(), 1);
    assert!(!mutes[0].active);

    let (kick_ix, kick_cmd) = make_mod_interaction(
        2,
        vec![102],
        "kick",
        vec![user_opt("user", 4), str_opt("reason", "Disruptive")],
        Some(target_resolved.clone()),
    );
    let kick_json = assert_valid_v2(
        &handle_interaction(&kick_ix, &kick_cmd, &cache, &t.deps).await?,
        false,
    )?;
    assert!(kick_json.contains("Disruptive"));
    assert!(t.ports.events()?.iter().any(|e| e == "kick:100:4"));

    let (ban_ix, ban_cmd) = make_mod_interaction(
        2,
        vec![102],
        "ban",
        vec![
            user_opt("user", 4),
            str_opt("reason", "Severe abuse"),
            int_opt("delete_days", 3),
        ],
        Some(target_resolved),
    );
    let ban_json = assert_valid_v2(
        &handle_interaction(&ban_ix, &ban_cmd, &cache, &t.deps).await?,
        false,
    )?;
    assert!(ban_json.contains("Severe abuse"));
    assert!(t.ports.events()?.iter().any(|e| e == "ban:100:4:259200"));
    Ok(())
}

#[tokio::test]
async fn tempban_rollback_and_unban_ordering_preserve_consistency()
-> Result<(), Box<dyn std::error::Error>> {
    let t = build_test_deps()?;
    let cache = seed_cache();
    let gid = GuildId::new(100)?;
    let mut cfg = GuildConfig::new(gid);
    cfg.locale = Locale::En;
    cfg.moderator_role_id = Some(RoleId::new(102)?);
    t.db.upsert_guild_config(&cfg).await?;

    let target_resolved = resolved_user_entry(make_user(4, "TargetMember", false), Some(vec![101]));

    t.ports.set_fail_ban(UserId::new(4)?, true)?;
    let (tb_ix, tb_cmd) = make_mod_interaction(
        2,
        vec![102],
        "tempban",
        vec![
            user_opt("user", 4),
            str_opt("duration", "2d"),
            str_opt("reason", "Raid"),
            int_opt("delete_days", 2),
        ],
        Some(target_resolved),
    );
    assert!(
        handle_interaction(&tb_ix, &tb_cmd, &cache, &t.deps)
            .await
            .is_err()
    );
    assert_eq!(
        t.db.list_expired_active(i64::MAX, 10).await?,
        Vec::<Infraction>::new()
    );

    t.ports.set_fail_ban(UserId::new(4)?, false)?;
    let tb_json = assert_valid_v2(
        &handle_interaction(&tb_ix, &tb_cmd, &cache, &t.deps).await?,
        false,
    )?;
    assert!(tb_json.contains("2d"));
    assert!(t.ports.events()?.iter().any(|e| e == "ban:100:4:172800"));

    let off_server_resolved = resolved_user_entry(make_user(4, "TargetMember", false), None);
    let (ub_ix, ub_cmd) = make_mod_interaction(
        2,
        vec![102],
        "unban",
        vec![user_opt("user", 4), str_opt("reason", "Appealed")],
        Some(off_server_resolved),
    );
    t.ports.set_fail_unban(UserId::new(4)?, true)?;
    assert!(
        handle_interaction(&ub_ix, &ub_cmd, &cache, &t.deps)
            .await
            .is_err()
    );
    let still_banned =
        t.db.list_infractions(
            gid,
            Some(UserId::new(4)?),
            Some(InfractionKind::Tempban),
            None,
        )
        .await?;
    assert!(still_banned[0].active);

    t.ports.set_fail_unban(UserId::new(4)?, false)?;
    let ub_json = assert_valid_v2(
        &handle_interaction(&ub_ix, &ub_cmd, &cache, &t.deps).await?,
        false,
    )?;
    assert!(ub_json.contains("TargetMember"));
    let unbanned =
        t.db.list_infractions(
            gid,
            Some(UserId::new(4)?),
            Some(InfractionKind::Tempban),
            None,
        )
        .await?;
    assert!(!unbanned[0].active);
    Ok(())
}

#[tokio::test]
async fn lock_unlock_and_logs_commands_audit_and_validate_v2()
-> Result<(), Box<dyn std::error::Error>> {
    let t = build_test_deps()?;
    let cache = seed_cache();
    let gid = GuildId::new(100)?;
    let mut cfg = GuildConfig::new(gid);
    cfg.locale = Locale::En;
    cfg.moderator_role_id = Some(RoleId::new(102)?);
    t.db.upsert_guild_config(&cfg).await?;

    let target_resolved = resolved_user_entry(make_user(4, "TargetMember", false), Some(vec![101]));
    let (warn_ix, warn_cmd) = make_mod_interaction(
        2,
        vec![102],
        "warn",
        vec![user_opt("user", 4), str_opt("reason", "History check")],
        Some(target_resolved.clone()),
    );
    let _ = assert_valid_v2(
        &handle_interaction(&warn_ix, &warn_cmd, &cache, &t.deps).await?,
        false,
    )?;

    let (lock_ix, lock_cmd) = make_mod_interaction(
        2,
        vec![102],
        "lock",
        vec![str_opt("reason", "Incident")],
        None,
    );
    let lock_json = assert_valid_v2(
        &handle_interaction(&lock_ix, &lock_cmd, &cache, &t.deps).await?,
        false,
    )?;
    assert!(lock_json.contains("<#200>"));
    let (unlock_ix, unlock_cmd) = make_mod_interaction(2, vec![102], "unlock", vec![], None);
    let _ = assert_valid_v2(
        &handle_interaction(&unlock_ix, &unlock_cmd, &cache, &t.deps).await?,
        false,
    )?;
    assert!(
        t.ports
            .events()?
            .iter()
            .any(|e| e == "lock:100:200:true:Incident")
    );
    assert!(
        t.ports
            .events()?
            .iter()
            .any(|e| e.starts_with("lock:100:200:false:"))
    );

    let (logs_ix, logs_cmd) = make_mod_interaction(
        2,
        vec![102],
        "logs",
        vec![user_opt("user", 4), int_opt("limit", 10)],
        Some(target_resolved),
    );
    let logs_json = assert_valid_v2(
        &handle_interaction(&logs_ix, &logs_cmd, &cache, &t.deps).await?,
        true,
    )?;
    assert!(logs_json.contains("WARN"));

    let empty_user = make_user(777, "CleanUser", false);
    let (empty_ix, empty_cmd) = make_mod_interaction(
        2,
        vec![102],
        "logs",
        vec![user_opt("user", 777)],
        Some(resolved_user_entry(empty_user, None)),
    );
    let empty_json = assert_valid_v2(
        &handle_interaction(&empty_ix, &empty_cmd, &cache, &t.deps).await?,
        true,
    )?;
    assert!(empty_json.contains("CleanUser"));
    Ok(())
}

#[tokio::test]
async fn expiry_reaper_task_unbans_expired_tempban_and_shuts_down()
-> Result<(), Box<dyn std::error::Error>> {
    let t = build_test_deps()?;
    let gid = GuildId::new(100)?;
    let mod_id = UserId::new(2)?;
    let past_ms = 1_000_000_i64;

    let expired_tb = Infraction::issue(
        InfractionId::new(501)?,
        gid,
        UserId::new(77)?,
        mod_id,
        InfractionKind::Tempban,
        "expired ban",
        Some(10),
        past_ms,
    )?;
    let expired_mute = Infraction::issue(
        InfractionId::new(502)?,
        gid,
        UserId::new(78)?,
        mod_id,
        InfractionKind::Mute,
        "expired mute",
        Some(10),
        past_ms,
    )?;
    t.db.record_infraction(&expired_tb).await?;
    t.db.record_infraction(&expired_mute).await?;

    let notified = t.ports.unban_notify.notified();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let handle = spawn_expiry_reaper(t.deps, Duration::from_millis(50), shutdown_rx);

    tokio::time::timeout(Duration::from_secs(2), notified).await?;
    for _ in 0..20 {
        let tb =
            t.db.get_infraction(gid, InfractionId::new(501)?)
                .await?
                .ok_or("missing tempban")?;
        let mt =
            t.db.get_infraction(gid, InfractionId::new(502)?)
                .await?
                .ok_or("missing mute")?;
        if !tb.active && !mt.active {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let _ = shutdown_tx.send(true);
    tokio::time::timeout(Duration::from_secs(2), handle).await??;

    let tb_after =
        t.db.get_infraction(gid, InfractionId::new(501)?)
            .await?
            .ok_or("missing tempban after reap")?;
    let mute_after =
        t.db.get_infraction(gid, InfractionId::new(502)?)
            .await?
            .ok_or("missing mute after reap")?;
    assert!(!tb_after.active);
    assert!(!mute_after.active);
    assert_eq!(t.ports.unban_count.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn cold_cache_moderation_hierarchy_fails_closed_and_verifies_via_rest()
-> Result<(), Box<dyn std::error::Error>> {
    use nebulosa_discord::TwilightRestAdapter;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let t = build_test_deps()?;
    let cache = seed_cache();
    let gid = GuildId::new(100)?;
    let mut cfg = GuildConfig::new(gid);
    cfg.locale = Locale::En;
    cfg.moderator_role_id = Some(RoleId::new(102)?);
    t.db.upsert_guild_config(&cfg).await?;

    // Target 777 is neither cached nor in resolved.members -> no REST configured => fail closed.
    let uncached_resolved = resolved_user_entry(make_user(777, "Ghost", false), None);
    let (warn_ix, warn_cmd) = make_mod_interaction(
        2,
        vec![102],
        "warn",
        vec![user_opt("user", 777), str_opt("reason", "test")],
        Some(uncached_resolved.clone()),
    );
    assert!(
        handle_interaction(&warn_ix, &warn_cmd, &cache, &t.deps)
            .await
            .is_err()
    );
    assert_eq!(
        t.db.list_infractions(gid, None, None, None).await?,
        Vec::<Infraction>::new()
    );

    // REST returns 500 -> still fails closed.
    let fail_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v10/guilds/100/members/777"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&fail_server)
        .await;
    let fail_http = Arc::new(
        twilight_http::Client::builder()
            .token("Bot test".to_owned())
            .proxy(
                fail_server.uri().trim_start_matches("http://").to_owned(),
                true,
            )
            .ratelimiter(None)
            .build(),
    );
    let fail_deps = t
        .deps
        .clone()
        .with_rest(Arc::new(TwilightRestAdapter::new(fail_http)));
    assert!(
        handle_interaction(&warn_ix, &warn_cmd, &cache, &fail_deps)
            .await
            .is_err()
    );
    assert_eq!(
        t.db.list_infractions(gid, None, None, None).await?,
        Vec::<Infraction>::new()
    );

    // REST resolves higher-role member (role 103, pos 25 >= mod pos 20) -> blocked cleanly.
    let ok_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v10/guilds/100/members/777"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "deaf": false,
            "mute": false,
            "flags": 0,
            "roles": ["103"],
            "joined_at": "2026-01-01T00:00:00.000000+00:00",
            "user": { "id": "777", "username": "SeniorMod", "discriminator": "0", "bot": false }
        })))
        .mount(&ok_server)
        .await;
    let ok_http = Arc::new(
        twilight_http::Client::builder()
            .token("Bot test".to_owned())
            .proxy(
                ok_server.uri().trim_start_matches("http://").to_owned(),
                true,
            )
            .ratelimiter(None)
            .build(),
    );
    let ok_deps = t
        .deps
        .with_rest(Arc::new(TwilightRestAdapter::new(ok_http)));
    let resp = handle_interaction(&warn_ix, &warn_cmd, &cache, &ok_deps).await?;
    let json = assert_valid_v2(&resp, true)?;
    assert!(json.contains("Cannot moderate"));
    assert_eq!(
        t.db.list_infractions(gid, None, None, None).await?,
        Vec::<Infraction>::new()
    );
    Ok(())
}
