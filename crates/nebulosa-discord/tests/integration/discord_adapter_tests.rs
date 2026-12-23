//! Integration tests for `nebulosa-discord` commands, Components V2 validation,
//! RBAC authorization, case-insensitive `/help` autocomplete, and legacy `custom_id` rejection.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use nebulosa_app::{
    AppError, BoxFuture, CardFormat, CardRenderPort, CardRenderRequest, GuildConfigRepo,
    GuildConfigService, HelpCatalog, NebulosaCaches, RenderedCard, StoragePort, Translator,
};
use nebulosa_discord::commands::{
    CID_DOCTOR_REFRESH, CID_HELP_SELECT, CID_SETUP_LOCALE, CID_SETUP_POLICY_TOGGLE,
    dispatch_interaction, registered_commands,
};
use nebulosa_discord::{BotDependencies, validate_v2_components};
use nebulosa_domain::{GuildConfig, GuildId, Locale, SetupPolicy};
use twilight_cache_inmemory::DefaultInMemoryCache;
use twilight_model::application::command::{CommandOptionType, CommandType};
use twilight_model::application::interaction::application_command::{
    CommandData, CommandDataOption, CommandOptionValue,
};
use twilight_model::application::interaction::message_component::MessageComponentInteractionData;
use twilight_model::application::interaction::{
    Interaction, InteractionData, InteractionDataResolved, InteractionMember, InteractionType,
};
use twilight_model::channel::message::MessageFlags;
use twilight_model::channel::message::component::ComponentType;
use twilight_model::gateway::payload::incoming::{GuildCreate, Ready};
use twilight_model::guild::{
    AfkTimeout, DefaultMessageNotificationLevel, ExplicitContentFilter, Guild, Member, MemberFlags,
    MfaLevel, NSFWLevel, PartialMember, Permissions, PremiumTier, Role, RoleColors, RoleFlags,
    SystemChannelFlags, VerificationLevel,
};
use twilight_model::id::Id;
use twilight_model::oauth::{ApplicationFlags, ApplicationIntegrationMap, PartialApplication};
use twilight_model::user::{CurrentUser, User, UserFlags};
use twilight_model::util::{ImageHash, Timestamp};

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

fn build_deps() -> Result<(BotDependencies, Arc<InMemoryGuildRepo>), Box<dyn std::error::Error>> {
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
        Arc::new(StubRenderer),
    );
    Ok((deps, repo))
}

fn make_user(id: u64, name: &str, bot: bool) -> User {
    User {
        accent_color: None,
        avatar: ImageHash::parse(b"0123456789abcdef0123456789abcdef").ok(),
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

fn seed_guild_cache() -> DefaultInMemoryCache {
    let cache = nebulosa_discord::default_cache();
    cache.update(&GuildCreate::Available(build_test_guild()));
    cache.update(&build_test_ready());
    cache
}

fn build_test_guild() -> Guild {
    let owner = make_user(1, "OwnerUser", false);
    let manager = make_user(2, "ManagerUser", false);
    let admin = make_user(3, "AdminUser", false);
    let member = make_user(4, "RegularUser", false);
    let bot_user = make_user(999, "Nebulosa", true);

    let everyone = make_role(
        100,
        "@everyone",
        0,
        Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
    );
    let mod_role = make_role(101, "Moderator", 10, Permissions::MANAGE_GUILD);
    let admin_role = make_role(102, "Admin", 20, Permissions::ADMINISTRATOR);

    Guild {
        afk_channel_id: None,
        afk_timeout: AfkTimeout::FIVE_MINUTES,
        application_id: None,
        approximate_member_count: Some(150),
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
        icon: ImageHash::parse(b"abcdef0123456789abcdef0123456789").ok(),
        id: Id::new(100),
        joined_at: None,
        large: false,
        max_members: None,
        max_presences: None,
        max_stage_video_channel_users: None,
        max_video_channel_users: None,
        member_count: Some(150),
        members: vec![
            make_member(owner, Vec::new()),
            make_member(manager, vec![Id::new(101)]),
            make_member(admin, vec![Id::new(102)]),
            make_member(member, Vec::new()),
            make_member(bot_user, vec![Id::new(102)]),
        ],
        mfa_level: MfaLevel::None,
        name: "Nebulosa Constellation".to_owned(),
        nsfw_level: NSFWLevel::Default,
        owner_id: Id::new(1),
        owner: None,
        permissions: Some(Permissions::ADMINISTRATOR),
        preferred_locale: "es-ES".to_owned(),
        premium_progress_bar_enabled: false,
        premium_subscription_count: Some(4),
        premium_tier: PremiumTier::Tier1,
        presences: Vec::new(),
        public_updates_channel_id: None,
        roles: vec![everyone, mod_role, admin_role],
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

fn build_test_ready() -> Ready {
    Ready {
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
            avatar: ImageHash::parse(b"0123456789abcdef0123456789abcdef").ok(),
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
    }
}

fn guild_command_interaction(
    user_id: u64,
    roles: Vec<u64>,
    cmd_name: &str,
    options: Vec<CommandDataOption>,
    resolved: Option<InteractionDataResolved>,
    kind: InteractionType,
) -> Interaction {
    Interaction {
        app_permissions: Some(
            Permissions::VIEW_CHANNEL
                | Permissions::SEND_MESSAGES
                | Permissions::EMBED_LINKS
                | Permissions::ATTACH_FILES,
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
        data: Some(InteractionData::ApplicationCommand(Box::new(CommandData {
            guild_id: Some(Id::new(100)),
            id: Id::new(777),
            kind: CommandType::ChatInput,
            name: cmd_name.to_owned(),
            options,
            resolved,
            target_id: None,
        }))),
        entitlements: Vec::new(),
        guild: None,
        guild_id: Some(Id::new(100)),
        guild_locale: Some("es-ES".to_owned()),
        id: Id::new(888),
        kind,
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
            permissions: None,
            premium_since: None,
            roles: roles.into_iter().map(Id::new).collect(),
            user: Some(make_user(user_id, &format!("User{user_id}"), false)),
        }),
        message: None,
        token: "ix-token".to_owned(),
        user: None,
    }
}

fn guild_component_interaction(
    user_id: u64,
    roles: Vec<u64>,
    custom_id: &str,
    values: Vec<String>,
) -> Interaction {
    Interaction {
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
        data: Some(InteractionData::MessageComponent(Box::new(
            MessageComponentInteractionData {
                component_type: if values.is_empty() {
                    ComponentType::Button
                } else {
                    ComponentType::TextSelectMenu
                },
                custom_id: custom_id.to_owned(),
                resolved: None,
                values,
            },
        ))),
        entitlements: Vec::new(),
        guild: None,
        guild_id: Some(Id::new(100)),
        guild_locale: Some("es-ES".to_owned()),
        id: Id::new(889),
        kind: InteractionType::MessageComponent,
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
            user: Some(make_user(user_id, &format!("User{user_id}"), false)),
        }),
        message: None,
        token: "ix-token".to_owned(),
        user: None,
    }
}

fn sample_setup_options() -> Vec<CommandDataOption> {
    vec![
        CommandDataOption {
            name: "locale".to_owned(),
            value: CommandOptionValue::String("ja".to_owned()),
        },
        CommandDataOption {
            name: "moderator_role".to_owned(),
            value: CommandOptionValue::Role(Id::new(101)),
        },
        CommandDataOption {
            name: "audit_channel".to_owned(),
            value: CommandOptionValue::Channel(Id::new(200)),
        },
        CommandDataOption {
            name: "welcome".to_owned(),
            value: CommandOptionValue::Boolean(true),
        },
        CommandDataOption {
            name: "goodbye".to_owned(),
            value: CommandOptionValue::Boolean(true),
        },
        CommandDataOption {
            name: "xp".to_owned(),
            value: CommandOptionValue::Boolean(false),
        },
        CommandDataOption {
            name: "tickets".to_owned(),
            value: CommandOptionValue::Integer(180),
        },
        CommandDataOption {
            name: "daily".to_owned(),
            value: CommandOptionValue::Integer(250),
        },
        CommandDataOption {
            name: "setup_policy".to_owned(),
            value: CommandOptionValue::String("strict_admin".to_owned()),
        },
    ]
}

#[tokio::test]
async fn setup_configures_guild_enforces_rbac_and_validates_v2()
-> Result<(), Box<dyn std::error::Error>> {
    let (deps, repo) = build_deps()?;
    let cache = seed_guild_cache();
    let gid = GuildId::new(100)?;

    let denied_ix = guild_command_interaction(
        4,
        vec![],
        "setup",
        vec![],
        None,
        InteractionType::ApplicationCommand,
    );
    let denied_resp = dispatch_interaction(&denied_ix, &cache, &deps, Locale::Es, 1).await;
    let denied_data = denied_resp.data.as_ref().ok_or("missing denied data")?;
    assert_eq!(
        denied_data.flags,
        Some(MessageFlags::EPHEMERAL | MessageFlags::IS_COMPONENTS_V2)
    );
    validate_v2_components(
        denied_data
            .components
            .as_ref()
            .ok_or("missing components")?,
    )?;

    let setup_ix = guild_command_interaction(
        2,
        vec![101],
        "setup",
        sample_setup_options(),
        None,
        InteractionType::ApplicationCommand,
    );
    let setup_resp = dispatch_interaction(&setup_ix, &cache, &deps, Locale::Es, 1).await;
    let setup_data = setup_resp.data.as_ref().ok_or("missing setup data")?;
    assert_eq!(
        setup_data.flags,
        Some(MessageFlags::EPHEMERAL | MessageFlags::IS_COMPONENTS_V2)
    );
    validate_v2_components(setup_data.components.as_ref().ok_or("missing components")?)?;

    let saved = repo
        .get_guild_config(gid)
        .await?
        .ok_or("config should be persisted")?;
    assert_eq!(saved.locale, Locale::Ja);
    assert_eq!(saved.setup_policy, SetupPolicy::StrictAdminOnly);
    assert_eq!(
        saved.moderator_role_id.map(nebulosa_domain::RoleId::get),
        Some(101)
    );
    assert_eq!(
        saved
            .audit_log_channel_id
            .map(nebulosa_domain::ChannelId::get),
        Some(200)
    );
    assert!(saved.welcome.enabled && saved.goodbye.enabled && !saved.xp.enabled);
    assert_eq!(saved.tickets.retention_days, 180);
    assert_eq!(saved.daily_base_coins, 250);

    let manager_toggle = guild_component_interaction(2, vec![101], CID_SETUP_POLICY_TOGGLE, vec![]);
    let toggle_denied = dispatch_interaction(&manager_toggle, &cache, &deps, Locale::Es, 1).await;
    assert_eq!(
        toggle_denied.data.as_ref().and_then(|d| d.flags),
        Some(MessageFlags::EPHEMERAL | MessageFlags::IS_COMPONENTS_V2)
    );

    let admin_select =
        guild_component_interaction(3, vec![102], CID_SETUP_LOCALE, vec!["en".to_owned()]);
    let admin_ok = dispatch_interaction(&admin_select, &cache, &deps, Locale::Es, 1).await;
    let ok_components = admin_ok
        .data
        .as_ref()
        .and_then(|d| d.components.as_ref())
        .ok_or("missing updated components")?;
    validate_v2_components(ok_components)?;
    assert_eq!(deps.guild_configs.get_locale(gid).await?, Locale::En);

    Ok(())
}

#[tokio::test]
async fn doctor_renders_diagnostics_and_refreshes_v2() -> Result<(), Box<dyn std::error::Error>> {
    let (deps, _) = build_deps()?;
    let cache = seed_guild_cache();

    let commands = registered_commands();
    let names: Vec<&str> = commands.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "setup", "doctor", "info", "help", "config", "greeting", "mod", "ticket", "economy",
            "fun"
        ]
    );

    let doctor_ix = guild_command_interaction(
        3,
        vec![102],
        "doctor",
        vec![],
        None,
        InteractionType::ApplicationCommand,
    );
    let doctor_resp = dispatch_interaction(&doctor_ix, &cache, &deps, Locale::Es, 1).await;
    validate_v2_components(
        doctor_resp
            .data
            .as_ref()
            .and_then(|d| d.components.as_ref())
            .ok_or("doctor components")?,
    )?;

    let doctor_refresh = guild_component_interaction(3, vec![102], CID_DOCTOR_REFRESH, vec![]);
    let doctor_refresh_resp =
        dispatch_interaction(&doctor_refresh, &cache, &deps, Locale::Es, 1).await;
    validate_v2_components(
        doctor_refresh_resp
            .data
            .as_ref()
            .and_then(|d| d.components.as_ref())
            .ok_or("doctor refresh components")?,
    )?;
    Ok(())
}

#[tokio::test]
async fn info_cards_render_server_user_and_bot_v2() -> Result<(), Box<dyn std::error::Error>> {
    let (deps, _) = build_deps()?;
    let cache = seed_guild_cache();

    for sub in ["server", "user", "bot"] {
        let resolved = if sub == "user" {
            Some(sample_resolved_user())
        } else {
            None
        };
        let sub_options = if sub == "user" {
            vec![CommandDataOption {
                name: "user".to_owned(),
                value: CommandOptionValue::User(Id::new(2)),
            }]
        } else {
            vec![]
        };
        let ix = guild_command_interaction(
            4,
            vec![],
            "info",
            vec![CommandDataOption {
                name: sub.to_owned(),
                value: CommandOptionValue::SubCommand(sub_options),
            }],
            resolved,
            InteractionType::ApplicationCommand,
        );
        let resp = dispatch_interaction(&ix, &cache, &deps, Locale::Es, 2).await;
        let data = resp.data.as_ref().ok_or("info data")?;
        assert_eq!(data.flags, Some(MessageFlags::IS_COMPONENTS_V2));
        validate_v2_components(data.components.as_ref().ok_or("info components")?)?;
    }
    Ok(())
}

fn sample_resolved_user() -> InteractionDataResolved {
    let mut users = HashMap::new();
    users.insert(Id::new(2), make_user(2, "ManagerUser", false));
    let mut members = HashMap::new();
    members.insert(
        Id::new(2),
        InteractionMember {
            avatar: None,
            avatar_decoration_data: None,
            banner: None,
            communication_disabled_until: None,
            flags: MemberFlags::empty(),
            joined_at: Timestamp::from_secs(1_700_000_000).ok(),
            nick: Some("StarMod".to_owned()),
            pending: false,
            permissions: Permissions::MANAGE_GUILD,
            premium_since: None,
            roles: vec![Id::new(101)],
        },
    );
    InteractionDataResolved {
        attachments: HashMap::new(),
        channels: HashMap::new(),
        members,
        messages: HashMap::new(),
        roles: HashMap::new(),
        users,
    }
}

#[tokio::test]
async fn help_autocomplete_and_unknown_custom_id_work() -> Result<(), Box<dyn std::error::Error>> {
    let (deps, _) = build_deps()?;
    let cache = seed_guild_cache();

    let auto_ix = guild_command_interaction(
        4,
        vec![],
        "help",
        vec![CommandDataOption {
            name: "command".to_owned(),
            value: CommandOptionValue::Focused("DIAGNÓSTICO".to_owned(), CommandOptionType::String),
        }],
        None,
        InteractionType::ApplicationCommandAutocomplete,
    );
    let auto_resp = dispatch_interaction(&auto_ix, &cache, &deps, Locale::Es, 1).await;
    let choices = auto_resp
        .data
        .as_ref()
        .and_then(|d| d.choices.as_ref())
        .ok_or("autocomplete choices")?;
    assert_ne!(
        choices,
        &Vec::<twilight_model::application::command::CommandOptionChoice>::new()
    );
    assert!(serde_json::to_string(choices)?.contains("doctor"));

    let help_ix = guild_command_interaction(
        4,
        vec![],
        "help",
        vec![],
        None,
        InteractionType::ApplicationCommand,
    );
    let help_resp = dispatch_interaction(&help_ix, &cache, &deps, Locale::Es, 1).await;
    validate_v2_components(
        help_resp
            .data
            .as_ref()
            .and_then(|d| d.components.as_ref())
            .ok_or("help components")?,
    )?;

    let help_sel = guild_component_interaction(4, vec![], CID_HELP_SELECT, vec!["mod".to_owned()]);
    let help_sel_resp = dispatch_interaction(&help_sel, &cache, &deps, Locale::Es, 1).await;
    let help_sel_components = help_sel_resp
        .data
        .as_ref()
        .and_then(|d| d.components.as_ref())
        .ok_or("help select components")?;
    validate_v2_components(help_sel_components)?;
    assert!(serde_json::to_string(help_sel_components)?.contains("/mod"));

    for legacy_cid in ["ticket:open", "confirm:confirm", "unknown:btn"] {
        let legacy_ix = guild_component_interaction(4, vec![], legacy_cid, vec![]);
        let legacy_resp = dispatch_interaction(&legacy_ix, &cache, &deps, Locale::En, 1).await;
        let data = legacy_resp.data.as_ref().ok_or("legacy data")?;
        assert_eq!(
            data.flags,
            Some(MessageFlags::EPHEMERAL | MessageFlags::IS_COMPONENTS_V2)
        );
        let comps = data.components.as_ref().ok_or("legacy comps")?;
        validate_v2_components(comps)?;
        assert!(serde_json::to_string(comps)?.contains("/setup"));
    }

    Ok(())
}

#[tokio::test]
async fn dispatch_interaction_routes_vertical_commands_and_v2_handlers()
-> Result<(), Box<dyn std::error::Error>> {
    let (deps, _) = build_deps()?;
    let cache = seed_guild_cache();

    let fun_ix = guild_command_interaction(
        4,
        vec![],
        "fun",
        vec![CommandDataOption {
            name: "dice".to_owned(),
            value: CommandOptionValue::SubCommand(vec![]),
        }],
        None,
        InteractionType::ApplicationCommand,
    );
    let fun_resp = dispatch_interaction(&fun_ix, &cache, &deps, Locale::En, 1).await;
    let fun_comps = fun_resp
        .data
        .as_ref()
        .and_then(|d| d.components.as_ref())
        .ok_or("fun components")?;
    validate_v2_components(fun_comps)?;

    for cmd in ["config", "greeting", "mod", "ticket", "economy"] {
        let ix = guild_command_interaction(
            4,
            vec![],
            cmd,
            vec![],
            None,
            InteractionType::ApplicationCommand,
        );
        let resp = dispatch_interaction(&ix, &cache, &deps, Locale::En, 1).await;
        let json = serde_json::to_string(&resp)?;
        assert!(
            !json.contains("unknown slash command"),
            "command `{cmd}` was not routed by dispatch_interaction: {json}"
        );
    }

    for cid in ["v2:ticket:bar:claim:1", "v2:economy:lb:xp:1"] {
        let comp_ix = guild_component_interaction(4, vec![], cid, vec![]);
        let comp_resp = dispatch_interaction(&comp_ix, &cache, &deps, Locale::En, 1).await;
        let json = serde_json::to_string(&comp_resp)?;
        assert!(
            !json.contains("outdated"),
            "component `{cid}` fell back to stale handler: {json}"
        );
    }

    Ok(())
}
