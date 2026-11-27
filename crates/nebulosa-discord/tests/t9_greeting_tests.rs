//! Integration tests for T9 (`S2`, `S5`): `/greeting` command registration,
//! `PermissionKey::GreetingManage` RBAC, unified `dry_run` WYSIWYG previews,
//! `MemberAdd`/`MemberRemove` gateway dispatch, and bounded queue raid fallback.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nebulosa_app::greetings::{GreetingDispatchStatus, GreetingFallbackReason, GreetingQueue};
use nebulosa_app::{
    AppError, BoxFuture, CardDeliveryPort, CardFormat, CardRenderPort, CardRenderRequest,
    DiscordGatewayPort, GuildConfigRepo, GuildConfigService, HelpCatalog, NebulosaCaches,
    RenderedCard, StoragePort, Translator,
};
use nebulosa_discord::commands::greeting::{
    MemberGreetingEvent, build_greeting_service, create_command, dispatch_member_greeting,
    handle_interaction,
};
use nebulosa_discord::{
    BotDependencies, DiscordError, build_ephemeral_error_response, validate_v2_components,
};
use nebulosa_domain::{
    ChannelId, DomainError, GreetingMode, GuildConfig, GuildId, Locale, MessageId, PermissionKey,
    RoleId, UserId,
};
use tokio::sync::Notify;
use twilight_cache_inmemory::DefaultInMemoryCache;
use twilight_model::application::command::CommandType;
use twilight_model::application::interaction::application_command::{
    CommandData, CommandDataOption, CommandOptionValue,
};
use twilight_model::application::interaction::{
    Interaction, InteractionData, InteractionDataResolved, InteractionMember, InteractionType,
};
use twilight_model::channel::message::MessageFlags;
use twilight_model::gateway::payload::incoming::{GuildCreate, MemberAdd, MemberRemove, Ready};
use twilight_model::guild::{
    AfkTimeout, DefaultMessageNotificationLevel, ExplicitContentFilter, Guild, Member, MemberFlags,
    MfaLevel, NSFWLevel, PartialMember, Permissions, PremiumTier, Role, RoleColors, RoleFlags,
    SystemChannelFlags, VerificationLevel,
};
use twilight_model::id::Id;
use twilight_model::oauth::{ApplicationFlags, ApplicationIntegrationMap, PartialApplication};
use twilight_model::user::{CurrentUser, User, UserFlags};
use twilight_model::util::Timestamp;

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

struct StubStorage;
impl StoragePort for StubStorage {
    fn backend_name(&self) -> &'static str {
        "turso-local+supabase-outbox"
    }
}

enum RendererMode {
    AnimatedWebp,
    Failing,
    Gate {
        entered: Arc<Notify>,
        release: Arc<Notify>,
    },
}

struct MockCardRenderer {
    mode: RendererMode,
    calls: AtomicUsize,
}

impl MockCardRenderer {
    fn new(mode: RendererMode) -> Self {
        Self {
            mode,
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
            match &self.mode {
                RendererMode::AnimatedWebp => Ok(RenderedCard {
                    bytes: b"RIFF0000WEBPVP8X".to_vec(),
                    format: CardFormat::AnimatedWebp,
                }),
                RendererMode::Failing => Err(AppError::Render("simulated render error".to_owned())),
                RendererMode::Gate { entered, release } => {
                    entered.notify_one();
                    release.notified().await;
                    Ok(RenderedCard {
                        bytes: b"RIFFGATEWEBPVP8X".to_vec(),
                        format: CardFormat::AnimatedWebp,
                    })
                }
            }
        })
    }
}

struct RecordedCard {
    channel_id: ChannelId,
    title: Option<String>,
    body: String,
    format: CardFormat,
}

#[derive(Default)]
struct SpyOutbound {
    cards: Mutex<Vec<RecordedCard>>,
    texts: Mutex<Vec<(GuildId, ChannelId, String)>>,
    card_notify: Option<Arc<Notify>>,
}

impl CardDeliveryPort for SpyOutbound {
    fn send_rendered_card<'a>(
        &'a self,
        channel_id: ChannelId,
        title: Option<&'a str>,
        body: &'a str,
        card: &'a RenderedCard,
        _description: Option<&'a str>,
    ) -> BoxFuture<'a, Result<MessageId, AppError>> {
        Box::pin(async move {
            let mut guard = self
                .cards
                .lock()
                .map_err(|e| AppError::Discord(e.to_string()))?;
            guard.push(RecordedCard {
                channel_id,
                title: title.map(str::to_owned),
                body: body.to_owned(),
                format: card.format,
            });
            let id = MessageId::new(10_000 + u64::try_from(guard.len()).unwrap_or(1))?;
            if let Some(n) = &self.card_notify {
                n.notify_one();
            }
            Ok(id)
        })
    }

    fn send_v2_file<'a>(
        &'a self,
        _channel_id: ChannelId,
        _summary_markdown: &'a str,
        _filename: &'a str,
        _bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<MessageId, AppError>> {
        Box::pin(async { MessageId::new(1).map_err(AppError::from) })
    }

    fn send_dm_v2_file<'a>(
        &'a self,
        _user_id: UserId,
        _summary_markdown: &'a str,
        _filename: &'a str,
        _bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async { Ok(()) })
    }
}

impl DiscordGatewayPort for SpyOutbound {
    fn send_channel_message<'a>(
        &'a self,
        guild_id: GuildId,
        channel_id: ChannelId,
        text: &'a str,
    ) -> BoxFuture<'a, Result<MessageId, AppError>> {
        Box::pin(async move {
            let mut guard = self
                .texts
                .lock()
                .map_err(|e| AppError::Discord(e.to_string()))?;
            guard.push((guild_id, channel_id, text.to_owned()));
            MessageId::new(20_000 + u64::try_from(guard.len()).unwrap_or(1)).map_err(AppError::from)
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
        _guild_id: GuildId,
        _user_id: UserId,
        _add_roles: &'a [RoleId],
        _remove_roles: &'a [RoleId],
        _reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async { Ok(()) })
    }
}

fn build_test_deps(
    renderer: Arc<MockCardRenderer>,
    outbound: Arc<SpyOutbound>,
) -> Result<(BotDependencies, Arc<InMemoryGuildRepo>), Box<dyn std::error::Error>> {
    let repo = Arc::new(InMemoryGuildRepo::default());
    let caches = NebulosaCaches::new(64, 64);
    let translator = Arc::new(Translator::new()?);
    let guild_configs = Arc::new(GuildConfigService::new(repo.clone(), caches.clone()));
    let deps = BotDependencies::new(
        guild_configs,
        Arc::new(HelpCatalog::standard()),
        translator,
        caches,
        Arc::new(StubStorage),
        renderer,
    )
    .with_gateway(outbound.clone())
    .with_card_delivery(outbound);
    Ok((deps, repo))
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

fn make_role(id: u64, position: i64, permissions: Permissions) -> Role {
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
        name: format!("role_{id}"),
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
        approximate_member_count: Some(128),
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
        member_count: Some(128),
        members: vec![
            make_member(make_user(1, "Owner", false), vec![]),
            make_member(make_user(2, "Admin", false), vec![Id::new(102)]),
            make_member(make_user(3, "Greeter", false), vec![Id::new(103)]),
            make_member(make_user(4, "Member", false), vec![]),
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
        roles: vec![
            make_role(100, 0, Permissions::VIEW_CHANNEL),
            make_role(102, 20, Permissions::ADMINISTRATOR),
            make_role(103, 10, Permissions::MANAGE_GUILD),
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
    };
    cache.update(&GuildCreate::Available(guild));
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

fn greeting_interaction(
    user_id: u64,
    roles: Vec<u64>,
    subcommand: &str,
    sub_options: Vec<CommandDataOption>,
    resolved: Option<InteractionDataResolved>,
) -> (Interaction, CommandData) {
    let data = CommandData {
        guild_id: Some(Id::new(100)),
        id: Id::new(777),
        kind: CommandType::ChatInput,
        name: "greeting".to_owned(),
        options: vec![CommandDataOption {
            name: subcommand.to_owned(),
            value: CommandOptionValue::SubCommand(sub_options),
        }],
        resolved,
        target_id: None,
    };
    let ix = Interaction {
        app_permissions: Some(
            Permissions::VIEW_CHANNEL
                | Permissions::SEND_MESSAGES
                | Permissions::ATTACH_FILES
                | Permissions::EMBED_LINKS,
        ),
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
        data: Some(InteractionData::ApplicationCommand(Box::new(data.clone()))),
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
            roles: roles.into_iter().map(Id::new).collect(),
            user: Some(make_user(user_id, &format!("Actor{user_id}"), false)),
        }),
        message: None,
        token: "tok".to_owned(),
        user: None,
    };
    (ix, data)
}

#[test]
fn greeting_command_definition_has_five_locale_descriptions_and_subcommands() {
    let cmd = create_command();
    assert_eq!(cmd.name, "greeting");
    assert_eq!(
        cmd.default_member_permissions,
        Some(Permissions::MANAGE_GUILD)
    );
    let localizations = cmd.description_localizations.as_ref();
    assert!(localizations.is_some_and(|l| {
        l.contains_key("es-ES")
            && l.contains_key("es-419")
            && l.contains_key("ja")
            && l.contains_key("zh-CN")
    }));
    let sub_names: Vec<&str> = cmd.options.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(sub_names, vec!["config", "preview"]);
}

#[tokio::test]
async fn greeting_config_enforces_rbac_and_persists_admin_settings()
-> Result<(), Box<dyn std::error::Error>> {
    let renderer = Arc::new(MockCardRenderer::new(RendererMode::AnimatedWebp));
    let outbound = Arc::new(SpyOutbound::default());
    let (deps, repo) = build_test_deps(renderer, outbound)?;
    let cache = seed_cache();
    let gid = GuildId::new(100)?;

    // Plain user denied by PermissionKey::GreetingManage.
    let (denied_ix, denied_data) = greeting_interaction(
        4,
        vec![],
        "config",
        vec![CommandDataOption {
            name: "kind".to_owned(),
            value: CommandOptionValue::String("welcome".to_owned()),
        }],
        None,
    );
    let err = handle_interaction(&denied_ix, &denied_data, &cache, &deps)
        .await
        .err()
        .ok_or("expected permission denial")?;
    assert!(matches!(
        err,
        DiscordError::App(AppError::Domain(DomainError::PermissionDenied(
            "greeting.manage"
        )))
    ));
    let err_resp = build_ephemeral_error_response(&err, Locale::En, &deps.translator);
    validate_v2_components(
        err_resp
            .data
            .as_ref()
            .and_then(|d| d.components.as_ref())
            .ok_or("missing error components")?,
    )?;

    // Admin configures welcome card and custom message.
    let (admin_ix, admin_data) = greeting_interaction(
        2,
        vec![102],
        "config",
        vec![
            CommandDataOption {
                name: "kind".to_owned(),
                value: CommandOptionValue::String("welcome".to_owned()),
            },
            CommandDataOption {
                name: "enabled".to_owned(),
                value: CommandOptionValue::Boolean(true),
            },
            CommandDataOption {
                name: "channel".to_owned(),
                value: CommandOptionValue::Channel(Id::new(555)),
            },
            CommandDataOption {
                name: "mode".to_owned(),
                value: CommandOptionValue::String("card".to_owned()),
            },
            CommandDataOption {
                name: "custom_message".to_owned(),
                value: CommandOptionValue::String("Orbiting {user} in {guild}!".to_owned()),
            },
        ],
        None,
    );
    let ok_resp = handle_interaction(&admin_ix, &admin_data, &cache, &deps).await?;
    let ok_data = ok_resp.data.as_ref().ok_or("missing response data")?;
    assert_eq!(
        ok_data.flags,
        Some(MessageFlags::EPHEMERAL | MessageFlags::IS_COMPONENTS_V2)
    );
    validate_v2_components(ok_data.components.as_ref().ok_or("missing components")?)?;

    let saved = repo
        .get_guild_config(gid)
        .await?
        .ok_or("missing saved guild config")?;
    assert!(saved.welcome.enabled);
    assert_eq!(saved.welcome.channel_id.map(ChannelId::get), Some(555));
    assert_eq!(saved.welcome.mode, GreetingMode::Card);
    assert_eq!(
        saved.welcome.custom_message.as_deref(),
        Some("Orbiting {user} in {guild}!")
    );
    Ok(())
}

#[tokio::test]
async fn greeting_config_supports_delegated_role_and_clearing_custom_message()
-> Result<(), Box<dyn std::error::Error>> {
    let renderer = Arc::new(MockCardRenderer::new(RendererMode::AnimatedWebp));
    let outbound = Arc::new(SpyOutbound::default());
    let (deps, repo) = build_test_deps(renderer, outbound)?;
    let cache = seed_cache();
    let gid = GuildId::new(100)?;

    let mut cfg = GuildConfig::new(gid);
    cfg.permission_roles
        .insert(PermissionKey::GreetingManage, vec![RoleId::new(103)?]);
    cfg.goodbye.custom_message = Some("Old goodbye".to_owned());
    repo.upsert_guild_config(&cfg).await?;

    let (delegated_ix, delegated_data) = greeting_interaction(
        3,
        vec![103],
        "config",
        vec![
            CommandDataOption {
                name: "kind".to_owned(),
                value: CommandOptionValue::String("goodbye".to_owned()),
            },
            CommandDataOption {
                name: "enabled".to_owned(),
                value: CommandOptionValue::Boolean(true),
            },
            CommandDataOption {
                name: "channel".to_owned(),
                value: CommandOptionValue::Channel(Id::new(556)),
            },
            CommandDataOption {
                name: "mode".to_owned(),
                value: CommandOptionValue::String("text".to_owned()),
            },
            CommandDataOption {
                name: "custom_message".to_owned(),
                value: CommandOptionValue::String(String::new()),
            },
        ],
        None,
    );
    let delegated_resp = handle_interaction(&delegated_ix, &delegated_data, &cache, &deps).await?;
    validate_v2_components(
        delegated_resp
            .data
            .as_ref()
            .and_then(|d| d.components.as_ref())
            .ok_or("missing delegated components")?,
    )?;
    let saved_goodbye = repo.get_guild_config(gid).await?.ok_or("missing cfg")?;
    assert!(saved_goodbye.goodbye.enabled);
    assert_eq!(
        saved_goodbye.goodbye.channel_id.map(ChannelId::get),
        Some(556)
    );
    assert_eq!(saved_goodbye.goodbye.mode, GreetingMode::Text);
    assert!(saved_goodbye.goodbye.custom_message.is_none());
    Ok(())
}

#[tokio::test]
async fn preview_uses_unified_pipeline_attaches_webp_and_flags_disabled_state()
-> Result<(), Box<dyn std::error::Error>> {
    let renderer = Arc::new(MockCardRenderer::new(RendererMode::AnimatedWebp));
    let outbound = Arc::new(SpyOutbound::default());
    let (deps, repo) = build_test_deps(renderer.clone(), outbound.clone())?;
    let cache = seed_cache();
    let gid = GuildId::new(100)?;

    let mut cfg = GuildConfig::new(gid);
    cfg.locale = Locale::Es;
    cfg.welcome.enabled = false;
    cfg.welcome.channel_id = Some(ChannelId::new(777)?);
    cfg.welcome.custom_message = Some("Hola {user}, bienvenido a {guild}".to_owned());
    repo.upsert_guild_config(&cfg).await?;

    let mut users = HashMap::new();
    users.insert(Id::new(42), make_user(42, "TargetStar", false));
    let mut members = HashMap::new();
    members.insert(
        Id::new(42),
        InteractionMember {
            avatar: None,
            avatar_decoration_data: None,
            banner: None,
            communication_disabled_until: None,
            flags: MemberFlags::empty(),
            joined_at: None,
            nick: Some("Estrella".to_owned()),
            pending: false,
            permissions: Permissions::VIEW_CHANNEL,
            premium_since: None,
            roles: vec![],
        },
    );
    let resolved = InteractionDataResolved {
        attachments: HashMap::new(),
        channels: HashMap::new(),
        members,
        messages: HashMap::new(),
        roles: HashMap::new(),
        users,
    };

    let (ix, data) = greeting_interaction(
        2,
        vec![102],
        "preview",
        vec![
            CommandDataOption {
                name: "kind".to_owned(),
                value: CommandOptionValue::String("welcome".to_owned()),
            },
            CommandDataOption {
                name: "member".to_owned(),
                value: CommandOptionValue::User(Id::new(42)),
            },
        ],
        Some(resolved),
    );

    let resp = handle_interaction(&ix, &data, &cache, &deps).await?;
    let resp_data = resp.data.as_ref().ok_or("missing preview data")?;
    assert_eq!(
        resp_data.flags,
        Some(MessageFlags::EPHEMERAL | MessageFlags::IS_COMPONENTS_V2)
    );
    let comps = resp_data
        .components
        .as_ref()
        .ok_or("missing preview components")?;
    validate_v2_components(comps)?;
    let attachments = resp_data
        .attachments
        .as_ref()
        .ok_or("missing card attachment")?;
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0].filename, "card.webp");

    let json = serde_json::to_string(comps)?;
    assert!(json.contains("attachment://card.webp"));
    assert!(json.contains("Estrella"));
    assert!(json.contains("<@42>"));
    assert!(json.contains("desactivados"));
    // Preview must never dispatch into live channels.
    assert!(outbound.cards.lock().map_err(|e| e.to_string())?.is_empty());
    assert!(outbound.texts.lock().map_err(|e| e.to_string())?.is_empty());
    assert_eq!(renderer.calls.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn gateway_member_add_remove_and_queue_raid_saturation_work()
-> Result<(), Box<dyn std::error::Error>> {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let card_notify = Arc::new(Notify::new());
    let renderer = Arc::new(MockCardRenderer::new(RendererMode::Gate {
        entered: entered.clone(),
        release: release.clone(),
    }));
    let outbound = Arc::new(SpyOutbound {
        card_notify: Some(card_notify.clone()),
        ..Default::default()
    });
    let (deps, repo) = build_test_deps(renderer, outbound.clone())?;
    let cache = seed_cache();
    let gid = GuildId::new(100)?;

    let mut cfg = GuildConfig::new(gid);
    cfg.locale = Locale::En;
    cfg.welcome.enabled = true;
    cfg.welcome.channel_id = Some(ChannelId::new(888)?);
    cfg.welcome.mode = GreetingMode::Card;
    cfg.goodbye.enabled = true;
    cfg.goodbye.channel_id = Some(ChannelId::new(889)?);
    cfg.goodbye.mode = GreetingMode::Text;
    repo.upsert_guild_config(&cfg).await?;

    let service = Arc::new(build_greeting_service(&deps));
    let queue = GreetingQueue::new(service, 1)?;

    let add_ev = |uid: u64| MemberAdd {
        guild_id: Id::new(100),
        member: make_member(make_user(uid, &format!("Joiner{uid}"), false), vec![]),
    };

    // Member 1 enters worker and blocks inside renderer Gate.
    assert!(matches!(
        dispatch_member_greeting(
            MemberGreetingEvent::Add(&add_ev(10)),
            &cache,
            &deps,
            Some(&queue)
        )
        .await?,
        GreetingDispatchStatus::Queued
    ));
    entered.notified().await;

    // Member 2 fills the 1-slot buffer.
    assert!(matches!(
        dispatch_member_greeting(
            MemberGreetingEvent::Add(&add_ev(11)),
            &cache,
            &deps,
            Some(&queue)
        )
        .await?,
        GreetingDispatchStatus::Queued
    ));

    // Member 3 saturates queue -> immediate Components V2 text fallback.
    let raid_status = dispatch_member_greeting(
        MemberGreetingEvent::Add(&add_ev(12)),
        &cache,
        &deps,
        Some(&queue),
    )
    .await?;
    assert!(matches!(
        raid_status,
        GreetingDispatchStatus::SentTextFallback {
            reason: GreetingFallbackReason::QueueSaturated,
            ..
        }
    ));

    // MemberRemove configured as GreetingMode::Text skips queue & delivers immediately.
    let remove_ev = MemberRemove {
        guild_id: Id::new(100),
        user: make_user(13, "Leaver13", false),
    };
    let goodbye_status = dispatch_member_greeting(
        MemberGreetingEvent::Remove(&remove_ev),
        &cache,
        &deps,
        Some(&queue),
    )
    .await?;
    assert!(matches!(
        goodbye_status,
        GreetingDispatchStatus::SentTextFallback {
            reason: GreetingFallbackReason::TextMode,
            ..
        }
    ));

    assert_eq!(outbound.texts.lock().map_err(|e| e.to_string())?.len(), 2);

    // Release gated card renderers and verify live card delivery finishes cleanly.
    release.notify_waiters();
    tokio::time::timeout(Duration::from_secs(2), card_notify.notified()).await?;
    let cards = outbound.cards.lock().map_err(|e| e.to_string())?;
    assert!(!cards.is_empty());
    assert_eq!(cards[0].channel_id, ChannelId::new(888)?);
    assert_eq!(cards[0].format, CardFormat::AnimatedWebp);
    assert!(
        cards[0]
            .title
            .as_deref()
            .is_some_and(|t| t.contains("Joiner10"))
    );
    assert!(cards[0].body.contains("<@10>"));
    Ok(())
}

#[tokio::test]
async fn preview_falls_back_cleanly_to_v2_text_when_card_renderer_errors()
-> Result<(), Box<dyn std::error::Error>> {
    let renderer = Arc::new(MockCardRenderer::new(RendererMode::Failing));
    let outbound = Arc::new(SpyOutbound::default());
    let (deps, repo) = build_test_deps(renderer, outbound)?;
    let cache = seed_cache();
    let gid = GuildId::new(100)?;

    let mut cfg = GuildConfig::new(gid);
    cfg.locale = Locale::ZhCn;
    cfg.welcome.enabled = true;
    cfg.welcome.channel_id = Some(ChannelId::new(777)?);
    cfg.welcome.mode = GreetingMode::Card;
    repo.upsert_guild_config(&cfg).await?;

    let (ix, data) = greeting_interaction(
        2,
        vec![102],
        "preview",
        vec![CommandDataOption {
            name: "kind".to_owned(),
            value: CommandOptionValue::String("welcome".to_owned()),
        }],
        None,
    );
    let resp = handle_interaction(&ix, &data, &cache, &deps).await?;
    let resp_data = resp.data.as_ref().ok_or("missing data")?;
    assert!(resp_data.attachments.is_none());
    let comps = resp_data.components.as_ref().ok_or("missing components")?;
    validate_v2_components(comps)?;
    let json = serde_json::to_string(comps)?;
    assert!(json.contains("Nebulosa Prime"));
    Ok(())
}

#[tokio::test]
async fn preview_rejects_unauthorized_and_dm_and_direct_dispatch_handles_disabled()
-> Result<(), Box<dyn std::error::Error>> {
    let renderer = Arc::new(MockCardRenderer::new(RendererMode::AnimatedWebp));
    let outbound = Arc::new(SpyOutbound::default());
    let (deps, _) = build_test_deps(renderer.clone(), outbound.clone())?;
    let cache = seed_cache();

    // Unprivileged member cannot run /greeting preview.
    let (plain_ix, plain_data) = greeting_interaction(
        4,
        vec![],
        "preview",
        vec![CommandDataOption {
            name: "kind".to_owned(),
            value: CommandOptionValue::String("welcome".to_owned()),
        }],
        None,
    );
    let denied = handle_interaction(&plain_ix, &plain_data, &cache, &deps)
        .await
        .err()
        .ok_or("expected preview permission denial")?;
    assert!(matches!(
        denied,
        DiscordError::App(AppError::Domain(DomainError::PermissionDenied(
            "greeting.manage"
        )))
    ));

    // DM invocation returns GuildOnly.
    let mut dm_ix = plain_ix;
    dm_ix.guild_id = None;
    let dm_err = handle_interaction(&dm_ix, &plain_data, &cache, &deps)
        .await
        .err()
        .ok_or("expected GuildOnly")?;
    assert!(matches!(dm_err, DiscordError::GuildOnly));

    // Live MemberAdd when disabled returns SkippedDisabled and performs zero renders/sends.
    let ev = MemberAdd {
        guild_id: Id::new(100),
        member: make_member(make_user(77, "QuietJoiner", false), vec![]),
    };
    let status =
        dispatch_member_greeting(MemberGreetingEvent::Add(&ev), &cache, &deps, None).await?;
    assert_eq!(status, GreetingDispatchStatus::SkippedDisabled);
    assert_eq!(renderer.calls.load(Ordering::SeqCst), 0);
    assert!(outbound.cards.lock().map_err(|e| e.to_string())?.is_empty());
    assert!(outbound.texts.lock().map_err(|e| e.to_string())?.is_empty());
    Ok(())
}
