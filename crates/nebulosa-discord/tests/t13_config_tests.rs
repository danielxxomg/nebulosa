//! Integration tests for T13 (`S1`, `S5`): `/config` command schema, 5-locale
//! localizations, RBAC (`SetupPolicy`), warn thresholds, granular `PermissionKey`
//! role overrides, XP settings/tiers, ticket retention/timers, and daily coins.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use nebulosa_app::{
    AppError, BoxFuture, CardFormat, CardRenderPort, CardRenderRequest, GuildConfigRepo,
    GuildConfigService, HelpCatalog, NebulosaCaches, RenderedCard, StoragePort, Translator,
};
use nebulosa_discord::commands::config::{create_command, handle_interaction};
use nebulosa_discord::{BotDependencies, default_cache, map_error_message, validate_v2_components};
use nebulosa_domain::{
    ChannelId, DomainError, GuildConfig, GuildId, LevelRoleMode, LevelRoleTier, Locale,
    PermissionKey, RoleId, SetupPolicy,
};
use twilight_cache_inmemory::DefaultInMemoryCache;
use twilight_model::application::command::{CommandOptionType, CommandType};
use twilight_model::application::interaction::application_command::{
    CommandData, CommandDataOption, CommandOptionValue,
};
use twilight_model::application::interaction::{Interaction, InteractionData, InteractionType};
use twilight_model::channel::message::MessageFlags;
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

fn seed_guild_cache() -> DefaultInMemoryCache {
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
    let ticket_role = make_role(103, "SupportStaff", 5, Permissions::empty());
    let reward_role_5 = make_role(205, "Level5", 3, Permissions::empty());
    let reward_role_10 = make_role(210, "Level10", 4, Permissions::empty());

    Guild {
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
            make_member(owner, Vec::new()),
            make_member(manager, vec![Id::new(101)]),
            make_member(admin, vec![Id::new(102)]),
            make_member(member, Vec::new()),
            make_member(bot_user, vec![Id::new(102)]),
        ],
        mfa_level: MfaLevel::None,
        name: "Nebulosa Lab".to_owned(),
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
            everyone,
            mod_role,
            admin_role,
            ticket_role,
            reward_role_5,
            reward_role_10,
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

fn config_interaction(
    user_id: u64,
    roles: Vec<u64>,
    permissions: Permissions,
    subcommand: &str,
    sub_options: Vec<CommandDataOption>,
) -> (Interaction, CommandData) {
    let role_ids: Vec<Id<RoleMarker>> = roles.into_iter().map(Id::new).collect();
    let cmd_data = CommandData {
        guild_id: Some(Id::new(100)),
        id: Id::new(1),
        name: "config".to_owned(),
        options: vec![CommandDataOption {
            name: subcommand.to_owned(),
            value: CommandOptionValue::SubCommand(sub_options),
        }],
        resolved: None,
        target_id: None,
        kind: CommandType::ChatInput,
    };

    let interaction = Interaction {
        app_permissions: Some(Permissions::ADMINISTRATOR),
        application_id: Id::new(555),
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
        id: Id::new(9001),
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
            permissions: Some(permissions),
            premium_since: None,
            roles: role_ids,
            user: Some(make_user(user_id, "Actor", false)),
        }),
        message: None,
        token: "test-token".to_owned(),
        user: None,
        attachment_size_limit: 0,
    };
    (interaction, cmd_data)
}

fn assert_ephemeral_v2_json(
    resp: &InteractionResponse,
) -> Result<String, Box<dyn std::error::Error>> {
    let data = resp.data.as_ref().ok_or("missing response data")?;
    assert_eq!(
        data.flags,
        Some(MessageFlags::EPHEMERAL | MessageFlags::IS_COMPONENTS_V2)
    );
    assert!(data.content.is_none());
    assert!(data.embeds.is_none());
    let components = data.components.as_ref().ok_or("missing components")?;
    validate_v2_components(components)?;
    Ok(serde_json::to_string(components)?)
}

#[test]
fn config_command_schema_and_5_locale_localizations_are_valid()
-> Result<(), Box<dyn std::error::Error>> {
    let cmd = create_command();
    assert_eq!(cmd.name, "config");
    assert_eq!(
        cmd.default_member_permissions,
        Some(Permissions::MANAGE_GUILD)
    );

    let locs = cmd
        .description_localizations
        .as_ref()
        .ok_or("missing description_localizations")?;
    for tag in ["es-ES", "es-419", "ja", "zh-CN"] {
        assert!(
            locs.get(tag).is_some_and(|v| !v.trim().is_empty()),
            "missing localization for {tag}"
        );
    }

    let sub_names: Vec<&str> = cmd
        .options
        .iter()
        .filter(|opt| opt.kind == CommandOptionType::SubCommand)
        .map(|opt| opt.name.as_str())
        .collect();
    assert_eq!(
        sub_names,
        vec!["view", "thresholds", "permissions", "xp", "retention"]
    );
    Ok(())
}

#[tokio::test]
async fn config_rbac_enforces_strict_admin_vs_manage_guild()
-> Result<(), Box<dyn std::error::Error>> {
    let (deps, repo) = build_deps()?;
    let cache = seed_guild_cache();
    let gid = GuildId::new(100)?;

    // Regular member is rejected under default AdminOrManageServer policy.
    let (ix_member, cmd_member) =
        config_interaction(4, vec![], Permissions::VIEW_CHANNEL, "view", vec![]);
    let err = handle_interaction(&ix_member, &cmd_member, &cache, &deps)
        .await
        .err()
        .ok_or("expected member to be denied")?;
    let msg = map_error_message(&err, Locale::En, &deps.translator);
    assert!(msg.contains("setup"), "unexpected error message: {msg}");

    // Manager (MANAGE_GUILD) succeeds under AdminOrManageServer.
    let (ix_mgr, cmd_mgr) = config_interaction(
        2,
        vec![101],
        Permissions::MANAGE_GUILD,
        "retention",
        vec![CommandDataOption {
            name: "daily_coins".to_owned(),
            value: CommandOptionValue::Integer(250),
        }],
    );
    let resp = handle_interaction(&ix_mgr, &cmd_mgr, &cache, &deps).await?;
    let json = assert_ephemeral_v2_json(&resp)?;
    assert!(json.contains("250 coins"));

    // Flip guild policy to StrictAdminOnly.
    repo.upsert_guild_config(&GuildConfig {
        setup_policy: SetupPolicy::StrictAdminOnly,
        ..deps.guild_configs.get_or_default(gid).await?
    })
    .await?;
    deps.guild_configs.invalidate(gid).await;

    // Manager is now rejected on both view and mutations!
    let (ix_mgr_view, cmd_mgr_view) =
        config_interaction(2, vec![101], Permissions::MANAGE_GUILD, "view", vec![]);
    let err = handle_interaction(&ix_mgr_view, &cmd_mgr_view, &cache, &deps)
        .await
        .err()
        .ok_or("expected manager to be denied under StrictAdminOnly")?;
    assert!(format!("{err}").contains("setup"));

    // Admin still passes under StrictAdminOnly.
    let (ix_admin_view, cmd_admin_view) =
        config_interaction(3, vec![102], Permissions::ADMINISTRATOR, "view", vec![]);
    let resp = handle_interaction(&ix_admin_view, &cmd_admin_view, &cache, &deps).await?;
    let json = assert_ephemeral_v2_json(&resp)?;
    assert!(json.contains("Nebulosa Lab"));
    Ok(())
}

#[tokio::test]
async fn config_thresholds_updates_clears_zero_and_rejects_invalid_ordering()
-> Result<(), Box<dyn std::error::Error>> {
    let (deps, _repo) = build_deps()?;
    let cache = seed_guild_cache();
    let gid = GuildId::new(100)?;

    // Valid update: mute_at=2, mute_duration=15m, kick_at=4, ban_at=6.
    let (ix, cmd) = config_interaction(
        3,
        vec![102],
        Permissions::ADMINISTRATOR,
        "thresholds",
        vec![
            CommandDataOption {
                name: "mute_at".to_owned(),
                value: CommandOptionValue::Integer(2),
            },
            CommandDataOption {
                name: "mute_duration".to_owned(),
                value: CommandOptionValue::String("15m".to_owned()),
            },
            CommandDataOption {
                name: "kick_at".to_owned(),
                value: CommandOptionValue::Integer(4),
            },
            CommandDataOption {
                name: "ban_at".to_owned(),
                value: CommandOptionValue::Integer(6),
            },
        ],
    );
    let resp = handle_interaction(&ix, &cmd, &cache, &deps).await?;
    let json = assert_ephemeral_v2_json(&resp)?;
    assert!(json.contains("2 warns (15m)"));
    assert!(json.contains("6 warns"));

    let saved = deps.guild_configs.get_or_default(gid).await?;
    assert_eq!(saved.warn_thresholds.mute_at, Some(2));
    assert_eq!(saved.warn_thresholds.mute_duration_secs, 900);
    assert_eq!(saved.warn_thresholds.kick_at, Some(4));
    assert_eq!(saved.warn_thresholds.ban_at, Some(6));

    // Passing 0 clears optional thresholds cleanly.
    let (ix_clear, cmd_clear) = config_interaction(
        3,
        vec![102],
        Permissions::ADMINISTRATOR,
        "thresholds",
        vec![
            CommandDataOption {
                name: "mute_at".to_owned(),
                value: CommandOptionValue::Integer(0),
            },
            CommandDataOption {
                name: "ban_at".to_owned(),
                value: CommandOptionValue::Integer(0),
            },
        ],
    );
    handle_interaction(&ix_clear, &cmd_clear, &cache, &deps).await?;
    let cleared = deps.guild_configs.get_or_default(gid).await?;
    assert_eq!(cleared.warn_thresholds.mute_at, None);
    assert_eq!(cleared.warn_thresholds.kick_at, Some(4));
    assert_eq!(cleared.warn_thresholds.ban_at, None);

    // Invalid ordering (ban_at <= kick_at) is rejected cleanly without mutating stored config.
    let (ix_bad, cmd_bad) = config_interaction(
        3,
        vec![102],
        Permissions::ADMINISTRATOR,
        "thresholds",
        vec![CommandDataOption {
            name: "ban_at".to_owned(),
            value: CommandOptionValue::Integer(4),
        }],
    );
    let err = handle_interaction(&ix_bad, &cmd_bad, &cache, &deps)
        .await
        .err()
        .ok_or("expected invalid ordering error")?;
    assert!(format!("{err}").contains("ban_at threshold"));
    let unchanged = deps.guild_configs.get_or_default(gid).await?;
    assert_eq!(unchanged.warn_thresholds.ban_at, None);
    Ok(())
}

#[tokio::test]
async fn config_permissions_supports_add_remove_and_clear() -> Result<(), Box<dyn std::error::Error>>
{
    let (deps, _repo) = build_deps()?;
    let cache = seed_guild_cache();
    let gid = GuildId::new(100)?;
    let r101 = RoleId::new(101)?;
    let r103 = RoleId::new(103)?;

    // Add 103 and 101 to tickets.manage.
    for role in [103_u64, 101_u64] {
        let (ix, cmd) = config_interaction(
            3,
            vec![102],
            Permissions::ADMINISTRATOR,
            "permissions",
            vec![
                CommandDataOption {
                    name: "permission".to_owned(),
                    value: CommandOptionValue::String("tickets.manage".to_owned()),
                },
                CommandDataOption {
                    name: "action".to_owned(),
                    value: CommandOptionValue::String("add".to_owned()),
                },
                CommandDataOption {
                    name: "role".to_owned(),
                    value: CommandOptionValue::Role(Id::new(role)),
                },
            ],
        );
        let resp = handle_interaction(&ix, &cmd, &cache, &deps).await?;
        assert_ephemeral_v2_json(&resp)?;
    }

    let cfg = deps.guild_configs.get_or_default(gid).await?;
    assert_eq!(
        cfg.permission_roles.get(&PermissionKey::TicketsManage),
        Some(&vec![r103, r101])
    );

    // Remove role 101.
    let (ix_rm, cmd_rm) = config_interaction(
        3,
        vec![102],
        Permissions::ADMINISTRATOR,
        "permissions",
        vec![
            CommandDataOption {
                name: "permission".to_owned(),
                value: CommandOptionValue::String("tickets.manage".to_owned()),
            },
            CommandDataOption {
                name: "action".to_owned(),
                value: CommandOptionValue::String("remove".to_owned()),
            },
            CommandDataOption {
                name: "role".to_owned(),
                value: CommandOptionValue::Role(Id::new(101)),
            },
        ],
    );
    handle_interaction(&ix_rm, &cmd_rm, &cache, &deps).await?;
    let cfg = deps.guild_configs.get_or_default(gid).await?;
    assert_eq!(
        cfg.permission_roles.get(&PermissionKey::TicketsManage),
        Some(&vec![r103])
    );

    // Clear all overrides for tickets.manage.
    let (ix_clr, cmd_clr) = config_interaction(
        3,
        vec![102],
        Permissions::ADMINISTRATOR,
        "permissions",
        vec![
            CommandDataOption {
                name: "permission".to_owned(),
                value: CommandOptionValue::String("tickets.manage".to_owned()),
            },
            CommandDataOption {
                name: "action".to_owned(),
                value: CommandOptionValue::String("clear".to_owned()),
            },
        ],
    );
    handle_interaction(&ix_clr, &cmd_clr, &cache, &deps).await?;
    let cfg = deps.guild_configs.get_or_default(gid).await?;
    assert!(
        !cfg.permission_roles
            .contains_key(&PermissionKey::TicketsManage)
    );
    Ok(())
}

#[tokio::test]
async fn config_xp_updates_channels_and_modes() -> Result<(), Box<dyn std::error::Error>> {
    let (deps, _repo) = build_deps()?;
    let cache = seed_guild_cache();
    let gid = GuildId::new(100)?;
    let ch_notify = ChannelId::new(501)?;
    let ch_ignore = ChannelId::new(502)?;

    let (ix_xp1, cmd_xp1) = config_interaction(
        3,
        vec![102],
        Permissions::ADMINISTRATOR,
        "xp",
        vec![
            CommandDataOption {
                name: "enabled".to_owned(),
                value: CommandOptionValue::Boolean(true),
            },
            CommandDataOption {
                name: "xp_per_message".to_owned(),
                value: CommandOptionValue::Integer(25),
            },
            CommandDataOption {
                name: "cooldown_secs".to_owned(),
                value: CommandOptionValue::Integer(45),
            },
            CommandDataOption {
                name: "min_chars".to_owned(),
                value: CommandOptionValue::Integer(5),
            },
            CommandDataOption {
                name: "notify_channel".to_owned(),
                value: CommandOptionValue::Channel(Id::new(501)),
            },
            CommandDataOption {
                name: "ignored_channel".to_owned(),
                value: CommandOptionValue::Channel(Id::new(502)),
            },
            CommandDataOption {
                name: "ignore_action".to_owned(),
                value: CommandOptionValue::String("add".to_owned()),
            },
            CommandDataOption {
                name: "mode".to_owned(),
                value: CommandOptionValue::String("cumulative".to_owned()),
            },
        ],
    );
    let resp = handle_interaction(&ix_xp1, &cmd_xp1, &cache, &deps).await?;
    let json = assert_ephemeral_v2_json(&resp)?;
    assert!(json.contains("25 XP"));
    assert!(json.contains("Cumulative"));

    let cfg = deps.guild_configs.get_or_default(gid).await?;
    assert_eq!(cfg.xp.xp_per_message, 25);
    assert_eq!(cfg.xp.cooldown_secs, 45);
    assert_eq!(cfg.xp.min_chars, 5);
    assert_eq!(cfg.xp.notify_channel_id, Some(ch_notify));
    assert!(cfg.xp.ignored_channels.contains(&ch_ignore));
    assert_eq!(cfg.xp.level_role_mode, LevelRoleMode::Cumulative);

    let (ix_clr, cmd_clr) = config_interaction(
        3,
        vec![102],
        Permissions::ADMINISTRATOR,
        "xp",
        vec![CommandDataOption {
            name: "ignore_action".to_owned(),
            value: CommandOptionValue::String("clear".to_owned()),
        }],
    );
    handle_interaction(&ix_clr, &cmd_clr, &cache, &deps).await?;
    let cfg = deps.guild_configs.get_or_default(gid).await?;
    assert!(cfg.xp.ignored_channels.is_empty());
    Ok(())
}

#[tokio::test]
async fn config_xp_manages_sorted_level_role_tiers() -> Result<(), Box<dyn std::error::Error>> {
    let (deps, _repo) = build_deps()?;
    let cache = seed_guild_cache();
    let gid = GuildId::new(100)?;
    let role_5 = RoleId::new(205)?;
    let role_10 = RoleId::new(210)?;

    for (lvl, role) in [(10, 210), (5, 205)] {
        let (ix, cmd) = config_interaction(
            3,
            vec![102],
            Permissions::ADMINISTRATOR,
            "xp",
            vec![
                CommandDataOption {
                    name: "level".to_owned(),
                    value: CommandOptionValue::Integer(lvl),
                },
                CommandDataOption {
                    name: "role".to_owned(),
                    value: CommandOptionValue::Role(Id::new(role)),
                },
                CommandDataOption {
                    name: "role_action".to_owned(),
                    value: CommandOptionValue::String("add".to_owned()),
                },
            ],
        );
        let resp = handle_interaction(&ix, &cmd, &cache, &deps).await?;
        assert_ephemeral_v2_json(&resp)?;
    }

    let cfg = deps.guild_configs.get_or_default(gid).await?;
    assert_eq!(
        cfg.xp.level_roles,
        vec![
            LevelRoleTier {
                level: 5,
                role_id: role_5,
            },
            LevelRoleTier {
                level: 10,
                role_id: role_10,
            },
        ]
    );

    let (ix_rm, cmd_rm) = config_interaction(
        3,
        vec![102],
        Permissions::ADMINISTRATOR,
        "xp",
        vec![
            CommandDataOption {
                name: "level".to_owned(),
                value: CommandOptionValue::Integer(10),
            },
            CommandDataOption {
                name: "role".to_owned(),
                value: CommandOptionValue::Role(Id::new(210)),
            },
            CommandDataOption {
                name: "role_action".to_owned(),
                value: CommandOptionValue::String("remove".to_owned()),
            },
        ],
    );
    handle_interaction(&ix_rm, &cmd_rm, &cache, &deps).await?;
    let cfg = deps.guild_configs.get_or_default(gid).await?;
    assert_eq!(
        cfg.xp.level_roles,
        vec![LevelRoleTier {
            level: 5,
            role_id: role_5,
        }]
    );
    Ok(())
}

#[tokio::test]
async fn config_retention_updates_timers_and_rejects_invalid_bounds()
-> Result<(), Box<dyn std::error::Error>> {
    let (deps, _repo) = build_deps()?;
    let cache = seed_guild_cache();
    let gid = GuildId::new(100)?;

    let (ix_ret, cmd_ret) = config_interaction(
        3,
        vec![102],
        Permissions::ADMINISTRATOR,
        "retention",
        vec![
            CommandDataOption {
                name: "transcript_days".to_owned(),
                value: CommandOptionValue::Integer(180),
            },
            CommandDataOption {
                name: "warn_hours".to_owned(),
                value: CommandOptionValue::Integer(24),
            },
            CommandDataOption {
                name: "close_hours".to_owned(),
                value: CommandOptionValue::Integer(72),
            },
            CommandDataOption {
                name: "daily_coins".to_owned(),
                value: CommandOptionValue::Integer(300),
            },
        ],
    );
    let resp_ret = handle_interaction(&ix_ret, &cmd_ret, &cache, &deps).await?;
    let json_ret = assert_ephemeral_v2_json(&resp_ret)?;
    assert!(json_ret.contains("180d"));
    assert!(json_ret.contains("300 coins"));

    let cfg = deps.guild_configs.get_or_default(gid).await?;
    assert_eq!(cfg.tickets.retention_days, 180);
    assert_eq!(cfg.tickets.warn_inactive_secs, 24 * 3_600);
    assert_eq!(cfg.tickets.close_inactive_secs, 72 * 3_600);
    assert_eq!(cfg.daily_base_coins, 300);

    let (ix_bad_ret, cmd_bad_ret) = config_interaction(
        3,
        vec![102],
        Permissions::ADMINISTRATOR,
        "retention",
        vec![
            CommandDataOption {
                name: "warn_hours".to_owned(),
                value: CommandOptionValue::Integer(72),
            },
            CommandDataOption {
                name: "close_hours".to_owned(),
                value: CommandOptionValue::Integer(72),
            },
        ],
    );
    let err = handle_interaction(&ix_bad_ret, &cmd_bad_ret, &cache, &deps)
        .await
        .err()
        .ok_or("expected TicketConfig::validate error")?;
    assert!(matches!(
        err,
        nebulosa_discord::DiscordError::App(AppError::Domain(DomainError::Validation(_)))
    ));
    Ok(())
}
