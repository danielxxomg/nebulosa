//! Independent verification probes for T8b (`S1`, `S2`, `S3`):
//! RBAC authorization/bypass, stale-cache & cold-cache edge cases, DM rejection,
//! Components V2 oversized/control inputs, `/help` autocomplete, i18n parity, and REST boundaries.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use nebulosa_app::{
    AppError, BoxFuture, CardFormat, CardRenderPort, CardRenderRequest, DiscordGatewayPort,
    FluentArgs, GuildConfigRepo, GuildConfigService, HelpCatalog, HelpModule, NebulosaCaches,
    RenderedCard, StoragePort, Translator,
};
use nebulosa_discord::commands::{
    CID_DOCTOR_REFRESH, CID_HELP_OVERVIEW, CID_HELP_SELECT, CID_SETUP_DOCTOR, CID_SETUP_HELP,
    CID_SETUP_LOCALE, CID_SETUP_POLICY_TOGGLE, CID_SETUP_REFRESH, dispatch_interaction,
    registered_commands,
};
use nebulosa_discord::{
    BotDependencies, TwilightRestAdapter, extract_actor_authority, validate_v2_components,
};
use nebulosa_domain::{GuildConfig, GuildId, Locale, SetupPolicy};
use twilight_cache_inmemory::DefaultInMemoryCache;
use twilight_http::Client as HttpClient;
use twilight_model::application::command::{CommandOptionType, CommandType};
use twilight_model::application::interaction::application_command::{
    CommandData, CommandDataOption, CommandOptionValue,
};
use twilight_model::application::interaction::message_component::MessageComponentInteractionData;
use twilight_model::application::interaction::{
    Interaction, InteractionData, InteractionDataResolved, InteractionMember, InteractionType,
};
use twilight_model::channel::message::MessageFlags;
use twilight_model::channel::message::component::{Component, ComponentType};
use twilight_model::gateway::payload::incoming::{GuildCreate, Ready};
use twilight_model::guild::{
    AfkTimeout, DefaultMessageNotificationLevel, ExplicitContentFilter, Guild, Member, MemberFlags,
    MfaLevel, NSFWLevel, PartialMember, Permissions, PremiumTier, Role, RoleColors, RoleFlags,
    SystemChannelFlags, VerificationLevel,
};
use twilight_model::http::interaction::{InteractionResponse, InteractionResponseType};
use twilight_model::id::Id;
use twilight_model::id::marker::RoleMarker;
use twilight_model::oauth::{ApplicationFlags, ApplicationIntegrationMap, PartialApplication};
use twilight_model::user::{CurrentUser, User, UserFlags};
use twilight_model::util::Timestamp;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[derive(Default)]
struct SpyGuildRepo {
    rows: Mutex<HashMap<GuildId, GuildConfig>>,
    writes: AtomicUsize,
}

impl GuildConfigRepo for SpyGuildRepo {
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
            self.writes.fetch_add(1, Ordering::SeqCst);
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

struct CommandIxParams<'a> {
    guild_id: Option<u64>,
    user_id: u64,
    roles: Vec<u64>,
    member_perms: Option<Permissions>,
    cmd_name: &'a str,
    options: Vec<CommandDataOption>,
    resolved: Option<InteractionDataResolved>,
    kind: InteractionType,
}

fn build_deps() -> Result<(BotDependencies, Arc<SpyGuildRepo>), Box<dyn std::error::Error>> {
    let repo = Arc::new(SpyGuildRepo::default());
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

fn make_user(id: u64, name: &str, global_name: Option<String>, bot: bool) -> User {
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
        global_name,
        id: Id::new(id),
        locale: None,
        mfa_enabled: None,
        name: name.to_owned(),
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

fn make_test_guild(guild_id: u64, guild_name: &str) -> Guild {
    Guild {
        afk_channel_id: None,
        afk_timeout: AfkTimeout::FIVE_MINUTES,
        application_id: None,
        approximate_member_count: Some(50),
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
        id: Id::new(guild_id),
        joined_at: None,
        large: false,
        max_members: None,
        max_presences: None,
        max_stage_video_channel_users: None,
        max_video_channel_users: None,
        member_count: Some(50),
        members: vec![
            make_member(
                make_user(1, "owner", Some("Owner".to_owned()), false),
                vec![],
            ),
            make_member(
                make_user(2, "manager", Some("Manager".to_owned()), false),
                vec![Id::new(101)],
            ),
            make_member(
                make_user(3, "admin", Some("Admin".to_owned()), false),
                vec![Id::new(102)],
            ),
            make_member(
                make_user(4, "plain", Some("Plain".to_owned()), false),
                vec![],
            ),
            make_member(
                make_user(999, "nebulosa", Some("Nebulosa".to_owned()), true),
                vec![Id::new(101)],
            ),
        ],
        mfa_level: MfaLevel::None,
        name: guild_name.to_owned(),
        nsfw_level: NSFWLevel::Default,
        owner_id: Id::new(1),
        owner: None,
        permissions: Some(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES),
        preferred_locale: "en-US".to_owned(),
        premium_progress_bar_enabled: false,
        premium_subscription_count: Some(0),
        premium_tier: PremiumTier::None,
        presences: Vec::new(),
        public_updates_channel_id: None,
        roles: vec![
            make_role(
                guild_id,
                0,
                Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
            ),
            make_role(101, 10, Permissions::MANAGE_GUILD),
            make_role(102, 20, Permissions::ADMINISTRATOR),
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

fn seed_guild_cache_with_name(guild_id: u64, guild_name: &str) -> DefaultInMemoryCache {
    let cache = nebulosa_discord::default_cache();
    cache.update(&GuildCreate::Available(make_test_guild(
        guild_id, guild_name,
    )));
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

fn make_command_ix(params: CommandIxParams<'_>) -> Interaction {
    let user = make_user(
        params.user_id,
        &format!("u{}", params.user_id),
        Some(format!("User{}", params.user_id)),
        false,
    );
    Interaction {
        app_permissions: Some(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES),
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
            guild_id: params.guild_id.map(Id::new),
            id: Id::new(777),
            kind: CommandType::ChatInput,
            name: params.cmd_name.to_owned(),
            options: params.options,
            resolved: params.resolved,
            target_id: None,
        }))),
        entitlements: Vec::new(),
        guild: None,
        guild_id: params.guild_id.map(Id::new),
        guild_locale: Some("en-US".to_owned()),
        id: Id::new(888),
        kind: params.kind,
        locale: Some("en-US".to_owned()),
        member: params.guild_id.map(|_| PartialMember {
            avatar: None,
            avatar_decoration_data: None,
            banner: None,
            communication_disabled_until: None,
            deaf: false,
            flags: MemberFlags::empty(),
            joined_at: None,
            mute: false,
            nick: None,
            permissions: params.member_perms,
            premium_since: None,
            roles: params.roles.into_iter().map(Id::new).collect(),
            user: Some(user.clone()),
        }),
        message: None,
        token: "tok".to_owned(),
        user: if params.guild_id.is_none() {
            Some(user)
        } else {
            None
        },
    }
}

fn make_component_ix(
    guild_id: Option<u64>,
    user_id: u64,
    roles: Vec<u64>,
    member_perms: Option<Permissions>,
    custom_id: &str,
    values: Vec<String>,
) -> Interaction {
    let user = make_user(
        user_id,
        &format!("u{user_id}"),
        Some(format!("User{user_id}")),
        false,
    );
    Interaction {
        app_permissions: Some(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES),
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
        guild_id: guild_id.map(Id::new),
        guild_locale: Some("en-US".to_owned()),
        id: Id::new(889),
        kind: InteractionType::MessageComponent,
        locale: Some("en-US".to_owned()),
        member: guild_id.map(|_| PartialMember {
            avatar: None,
            avatar_decoration_data: None,
            banner: None,
            communication_disabled_until: None,
            deaf: false,
            flags: MemberFlags::empty(),
            joined_at: None,
            mute: false,
            nick: None,
            permissions: member_perms,
            premium_since: None,
            roles: roles.into_iter().map(Id::new).collect(),
            user: Some(user.clone()),
        }),
        message: None,
        token: "tok".to_owned(),
        user: if guild_id.is_none() { Some(user) } else { None },
    }
}

fn assert_v2_response(
    resp: &InteractionResponse,
    expected_ephemeral: Option<bool>,
) -> Result<&[Component], Box<dyn std::error::Error>> {
    let data = resp.data.as_ref().ok_or("missing response data")?;
    assert!(data.content.is_none(), "V2 response must have content=None");
    assert!(data.embeds.is_none(), "V2 response must have embeds=None");
    let flags = data.flags.ok_or("missing message flags")?;
    assert!(flags.contains(MessageFlags::IS_COMPONENTS_V2));
    if let Some(eph) = expected_ephemeral {
        assert_eq!(flags.contains(MessageFlags::EPHEMERAL), eph);
    }
    let comps = data.components.as_deref().ok_or("missing components")?;
    validate_v2_components(comps)?;
    Ok(comps)
}

fn count_text_display_chars(components: &[Component]) -> usize {
    let mut sum = 0;
    for comp in components {
        match comp {
            Component::TextDisplay(td) => sum += td.content.chars().count(),
            Component::Container(c) => sum += count_text_display_chars(&c.components),
            Component::Section(s) => sum += count_text_display_chars(&s.components),
            _ => {}
        }
    }
    sum
}

async fn probe_read_surfaces_for_actor(
    deps: &BotDependencies,
    repo: &SpyGuildRepo,
    cache: &DefaultInMemoryCache,
    uid: u64,
    roles: &[u64],
    expected_ok: bool,
    policy_label: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let read_surfaces = vec![
        make_command_ix(CommandIxParams {
            guild_id: Some(100),
            user_id: uid,
            roles: roles.to_vec(),
            member_perms: None,
            cmd_name: "setup",
            options: vec![],
            resolved: None,
            kind: InteractionType::ApplicationCommand,
        }),
        make_command_ix(CommandIxParams {
            guild_id: Some(100),
            user_id: uid,
            roles: roles.to_vec(),
            member_perms: None,
            cmd_name: "doctor",
            options: vec![],
            resolved: None,
            kind: InteractionType::ApplicationCommand,
        }),
        make_component_ix(
            Some(100),
            uid,
            roles.to_vec(),
            None,
            CID_SETUP_REFRESH,
            vec![],
        ),
        make_component_ix(
            Some(100),
            uid,
            roles.to_vec(),
            None,
            CID_SETUP_DOCTOR,
            vec![],
        ),
        make_component_ix(
            Some(100),
            uid,
            roles.to_vec(),
            None,
            CID_DOCTOR_REFRESH,
            vec![],
        ),
    ];

    for ix in read_surfaces {
        let writes_before = repo.writes.load(Ordering::SeqCst);
        let resp = dispatch_interaction(&ix, cache, deps, Locale::Es, 1).await;
        let comps = assert_v2_response(&resp, None)?;
        assert_eq!(repo.writes.load(Ordering::SeqCst), writes_before);
        let json = serde_json::to_string(comps)?;
        if expected_ok {
            assert!(
                !json.contains("`setup`"),
                "authorized actor {uid} got permission error under {policy_label}: {json}"
            );
        } else {
            assert_eq!(resp.kind, InteractionResponseType::ChannelMessageWithSource);
            let flags = resp.data.as_ref().and_then(|d| d.flags);
            assert!(flags.is_some_and(|f| f.contains(MessageFlags::EPHEMERAL)));
            assert!(json.contains("setup"));
        }
    }
    Ok(())
}

async fn probe_write_surfaces_for_actor(
    deps: &BotDependencies,
    repo: &SpyGuildRepo,
    cache: &DefaultInMemoryCache,
    baseline_cfg: &GuildConfig,
    uid: u64,
    roles: &[u64],
    expected_ok: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let gid = baseline_cfg.guild_id;
    let write_surfaces = vec![
        make_command_ix(CommandIxParams {
            guild_id: Some(100),
            user_id: uid,
            roles: roles.to_vec(),
            member_perms: None,
            cmd_name: "setup",
            options: vec![
                CommandDataOption {
                    name: "locale".to_owned(),
                    value: CommandOptionValue::String("en".to_owned()),
                },
                CommandDataOption {
                    name: "setup_policy".to_owned(),
                    value: CommandOptionValue::String("admin_or_manage".to_owned()),
                },
            ],
            resolved: None,
            kind: InteractionType::ApplicationCommand,
        }),
        make_component_ix(
            Some(100),
            uid,
            roles.to_vec(),
            None,
            CID_SETUP_LOCALE,
            vec!["zh-CN".to_owned()],
        ),
        make_component_ix(
            Some(100),
            uid,
            roles.to_vec(),
            None,
            CID_SETUP_POLICY_TOGGLE,
            vec![],
        ),
    ];

    for ix in write_surfaces {
        repo.upsert_guild_config(baseline_cfg).await?;
        deps.guild_configs.invalidate(gid).await;
        let writes_before = repo.writes.load(Ordering::SeqCst);

        let resp = dispatch_interaction(&ix, cache, deps, Locale::Es, 1).await;
        assert_v2_response(&resp, None)?;

        let persisted = repo.get_guild_config(gid).await?.ok_or("missing cfg")?;
        let cached = deps
            .guild_configs
            .caches()
            .get_guild_config(gid)
            .await
            .ok_or("missing cache")?;
        if expected_ok {
            assert_eq!(repo.writes.load(Ordering::SeqCst), writes_before + 1);
            assert_ne!(&persisted, baseline_cfg);
            assert_eq!(*cached, persisted);
        } else {
            assert_eq!(repo.writes.load(Ordering::SeqCst), writes_before);
            assert_eq!(&persisted, baseline_cfg);
            assert_eq!(*cached, *baseline_cfg);
        }
    }
    Ok(())
}

#[tokio::test]
async fn t8b_probe_rbac_all_surfaces_policies_and_immutable_rejection()
-> Result<(), Box<dyn std::error::Error>> {
    let (deps, repo) = build_deps()?;
    let cache = seed_guild_cache_with_name(100, "Nebula Prime");
    let gid = GuildId::new(100)?;
    let other_gid = GuildId::new(200)?;

    let mut other_cfg = GuildConfig::new(other_gid);
    other_cfg.locale = Locale::ZhCn;
    repo.upsert_guild_config(&other_cfg).await?;
    let initial_writes = repo.writes.load(Ordering::SeqCst);

    let actors = [
        (4_u64, vec![], false, false),
        (2_u64, vec![101], true, false),
        (3_u64, vec![102], true, true),
        (1_u64, vec![], true, true),
    ];

    for (policy, label) in [
        (SetupPolicy::AdminOrManageServer, "AdminOrManageServer"),
        (SetupPolicy::StrictAdminOnly, "StrictAdminOnly"),
    ] {
        let mut baseline_cfg = GuildConfig::new(gid);
        baseline_cfg.setup_policy = policy;
        baseline_cfg.locale = Locale::Ja;
        repo.upsert_guild_config(&baseline_cfg).await?;
        deps.guild_configs.invalidate(gid).await;

        for &(uid, ref roles, allow_default, allow_strict) in &actors {
            let expected_ok = match policy {
                SetupPolicy::AdminOrManageServer => allow_default,
                SetupPolicy::StrictAdminOnly => allow_strict,
            };
            Box::pin(probe_read_surfaces_for_actor(
                &deps,
                &repo,
                &cache,
                uid,
                roles,
                expected_ok,
                label,
            ))
            .await?;
            Box::pin(probe_write_surfaces_for_actor(
                &deps,
                &repo,
                &cache,
                &baseline_cfg,
                uid,
                roles,
                expected_ok,
            ))
            .await?;
        }
    }

    assert!(repo.writes.load(Ordering::SeqCst) > initial_writes);
    assert_eq!(repo.get_guild_config(other_gid).await?, Some(other_cfg));
    Ok(())
}

#[tokio::test]
async fn t8b_probe_dm_and_cold_cache_rbac() -> Result<(), Box<dyn std::error::Error>> {
    let (deps, repo) = build_deps()?;
    let cold_cache = nebulosa_discord::default_cache();

    for cmd in ["setup", "doctor"] {
        let dm_cmd = make_command_ix(CommandIxParams {
            guild_id: None,
            user_id: 1,
            roles: vec![],
            member_perms: None,
            cmd_name: cmd,
            options: vec![],
            resolved: None,
            kind: InteractionType::ApplicationCommand,
        });
        assert_v2_response(
            &dispatch_interaction(&dm_cmd, &cold_cache, &deps, Locale::En, 1).await,
            Some(true),
        )?;
    }

    let dm_info_srv = make_command_ix(CommandIxParams {
        guild_id: None,
        user_id: 1,
        roles: vec![],
        member_perms: None,
        cmd_name: "info",
        options: vec![CommandDataOption {
            name: "server".to_owned(),
            value: CommandOptionValue::SubCommand(vec![]),
        }],
        resolved: None,
        kind: InteractionType::ApplicationCommand,
    });
    assert_v2_response(
        &dispatch_interaction(&dm_info_srv, &cold_cache, &deps, Locale::En, 1).await,
        Some(true),
    )?;

    for cid in [
        CID_SETUP_LOCALE,
        CID_SETUP_POLICY_TOGGLE,
        CID_SETUP_REFRESH,
        CID_SETUP_DOCTOR,
        CID_DOCTOR_REFRESH,
    ] {
        let dm_comp = make_component_ix(None, 1, vec![], None, cid, vec!["en".to_owned()]);
        assert_v2_response(
            &dispatch_interaction(&dm_comp, &cold_cache, &deps, Locale::En, 1).await,
            Some(true),
        )?;
    }

    let plain_cold = make_command_ix(CommandIxParams {
        guild_id: Some(300),
        user_id: 44,
        roles: vec![],
        member_perms: Some(Permissions::VIEW_CHANNEL),
        cmd_name: "setup",
        options: vec![],
        resolved: None,
        kind: InteractionType::ApplicationCommand,
    });
    let plain_resp = dispatch_interaction(&plain_cold, &cold_cache, &deps, Locale::Es, 1).await;
    let plain_comps = assert_v2_response(&plain_resp, Some(true))?;
    assert!(serde_json::to_string(plain_comps)?.contains("setup"));

    let mgr_cold = make_command_ix(CommandIxParams {
        guild_id: Some(300),
        user_id: 45,
        roles: vec![],
        member_perms: Some(Permissions::MANAGE_GUILD),
        cmd_name: "setup",
        options: vec![CommandDataOption {
            name: "setup_policy".to_owned(),
            value: CommandOptionValue::String("strict_admin".to_owned()),
        }],
        resolved: None,
        kind: InteractionType::ApplicationCommand,
    });
    assert_v2_response(
        &dispatch_interaction(&mgr_cold, &cold_cache, &deps, Locale::Es, 1).await,
        Some(true),
    )?;
    assert_eq!(
        repo.get_guild_config(GuildId::new(300)?)
            .await?
            .map(|c| c.setup_policy),
        Some(SetupPolicy::StrictAdminOnly)
    );

    let mgr_cold_denied = make_command_ix(CommandIxParams {
        guild_id: Some(300),
        user_id: 45,
        roles: vec![],
        member_perms: Some(Permissions::MANAGE_GUILD),
        cmd_name: "doctor",
        options: vec![],
        resolved: None,
        kind: InteractionType::ApplicationCommand,
    });
    let denied_resp =
        dispatch_interaction(&mgr_cold_denied, &cold_cache, &deps, Locale::Es, 1).await;
    let denied_comps = assert_v2_response(&denied_resp, Some(true))?;
    assert!(serde_json::to_string(denied_comps)?.contains("setup"));
    Ok(())
}

#[tokio::test]
async fn t8b_probe_stale_cache_demotion_rbac_bypass() -> Result<(), Box<dyn std::error::Error>> {
    let (deps, repo) = build_deps()?;
    let gid = GuildId::new(100)?;
    let mut cfg = GuildConfig::new(gid);
    cfg.setup_policy = SetupPolicy::StrictAdminOnly;
    repo.upsert_guild_config(&cfg).await?;

    // User 3 is cached with role 102 (ADMINISTRATOR), while the live Discord interaction
    // reflects that their Admin role was removed (`roles: []`, `permissions: VIEW_CHANNEL`).
    let warm_cache = seed_guild_cache_with_name(100, "Nebula");
    let demoted_ix = make_component_ix(
        Some(100),
        3,
        vec![],
        Some(Permissions::VIEW_CHANNEL),
        CID_SETUP_LOCALE,
        vec!["en".to_owned()],
    );
    let auth = extract_actor_authority(&demoted_ix, &warm_cache)?;
    assert!(
        !auth.is_administrator && !auth.has_manage_guild,
        "RBAC bypass: stale cache granted is_administrator={} has_manage_guild={} to demoted user",
        auth.is_administrator,
        auth.has_manage_guild
    );

    let resp = dispatch_interaction(&demoted_ix, &warm_cache, &deps, Locale::Es, 1).await;
    let comps = assert_v2_response(&resp, Some(true))?;
    assert!(serde_json::to_string(comps)?.contains("setup"));
    assert_eq!(
        repo.get_guild_config(gid).await?.map(|c| c.locale),
        Some(Locale::Es)
    );
    Ok(())
}

#[tokio::test]
async fn t8b_probe_oversized_inputs_and_control_glyphs() -> Result<(), Box<dyn std::error::Error>> {
    let (deps, _) = build_deps()?;
    let long_guild = format!("{}✨\u{2068}CTL\u{2069}\n\r\u{202E}", "G".repeat(2_500));
    let cache = seed_guild_cache_with_name(100, &long_guild);

    let setup_mut = make_command_ix(CommandIxParams {
        guild_id: Some(100),
        user_id: 3,
        roles: vec![102],
        member_perms: None,
        cmd_name: "setup",
        options: vec![CommandDataOption {
            name: "welcome".to_owned(),
            value: CommandOptionValue::Boolean(true),
        }],
        resolved: None,
        kind: InteractionType::ApplicationCommand,
    });
    let setup_resp = dispatch_interaction(&setup_mut, &cache, &deps, Locale::Es, 1).await;
    let setup_comps = assert_v2_response(&setup_resp, Some(true))?;
    let total_chars = count_text_display_chars(setup_comps);
    eprintln!("OBSERVATION setup_mutated_oversized_guild_total_chars={total_chars}");

    let doctor_ix = make_command_ix(CommandIxParams {
        guild_id: Some(100),
        user_id: 3,
        roles: vec![102],
        member_perms: None,
        cmd_name: "doctor",
        options: vec![],
        resolved: None,
        kind: InteractionType::ApplicationCommand,
    });
    assert_v2_response(
        &dispatch_interaction(&doctor_ix, &cache, &deps, Locale::Es, 1).await,
        Some(true),
    )?;

    let info_srv = make_command_ix(CommandIxParams {
        guild_id: Some(100),
        user_id: 4,
        roles: vec![],
        member_perms: None,
        cmd_name: "info",
        options: vec![CommandDataOption {
            name: "server".to_owned(),
            value: CommandOptionValue::SubCommand(vec![]),
        }],
        resolved: None,
        kind: InteractionType::ApplicationCommand,
    });
    assert_v2_response(
        &dispatch_interaction(&info_srv, &cache, &deps, Locale::Es, 1).await,
        Some(false),
    )?;

    let long_user_name = format!("{}\u{2068}U\u{2069}\u{202E}", "U".repeat(2_200));
    let resolved_long_user = InteractionDataResolved {
        attachments: HashMap::new(),
        channels: HashMap::new(),
        members: HashMap::from([(
            Id::new(77),
            InteractionMember {
                avatar: None,
                avatar_decoration_data: None,
                banner: None,
                communication_disabled_until: None,
                flags: MemberFlags::empty(),
                joined_at: None,
                nick: None,
                pending: false,
                permissions: Permissions::VIEW_CHANNEL,
                premium_since: None,
                roles: vec![],
            },
        )]),
        messages: HashMap::new(),
        roles: HashMap::new(),
        users: HashMap::from([(
            Id::new(77),
            make_user(77, &long_user_name, Some(long_user_name.clone()), false),
        )]),
    };
    let info_usr = make_command_ix(CommandIxParams {
        guild_id: Some(100),
        user_id: 4,
        roles: vec![],
        member_perms: None,
        cmd_name: "info",
        options: vec![CommandDataOption {
            name: "user".to_owned(),
            value: CommandOptionValue::SubCommand(vec![CommandDataOption {
                name: "user".to_owned(),
                value: CommandOptionValue::User(Id::new(77)),
            }]),
        }],
        resolved: Some(resolved_long_user),
        kind: InteractionType::ApplicationCommand,
    });
    assert_v2_response(
        &dispatch_interaction(&info_usr, &cache, &deps, Locale::Es, 1).await,
        Some(false),
    )?;
    Ok(())
}

#[tokio::test]
async fn t8b_probe_help_autocomplete_and_unknown_custom_ids()
-> Result<(), Box<dyn std::error::Error>> {
    let (deps, _) = build_deps()?;
    let cache = seed_guild_cache_with_name(100, "Nebula");
    let huge_query = format!("{}\u{2068}\u{2069}\u{0007}", "Q".repeat(2_500));

    let help_huge = make_command_ix(CommandIxParams {
        guild_id: Some(100),
        user_id: 4,
        roles: vec![],
        member_perms: None,
        cmd_name: "help",
        options: vec![CommandDataOption {
            name: "command".to_owned(),
            value: CommandOptionValue::String(huge_query.clone()),
        }],
        resolved: None,
        kind: InteractionType::ApplicationCommand,
    });
    assert_v2_response(
        &dispatch_interaction(&help_huge, &cache, &deps, Locale::Es, 1).await,
        Some(false),
    )?;

    for (query, expected_id) in [
        ("", Some("setup")),
        ("DIAGNÓSTICO", Some("doctor")),
        ("ヘルプ", Some("help")),
        ("工单", Some("ticket")),
        ("BaNaNa", Some("fun")),
        (&huge_query, None),
    ] {
        let auto_ix = make_command_ix(CommandIxParams {
            guild_id: None,
            user_id: 4,
            roles: vec![],
            member_perms: None,
            cmd_name: "help",
            options: vec![CommandDataOption {
                name: "command".to_owned(),
                value: CommandOptionValue::Focused(query.to_owned(), CommandOptionType::String),
            }],
            resolved: None,
            kind: InteractionType::ApplicationCommandAutocomplete,
        });
        let resp = dispatch_interaction(&auto_ix, &cache, &deps, Locale::Ja, 1).await;
        let choices = resp
            .data
            .as_ref()
            .and_then(|d| d.choices.as_ref())
            .ok_or("missing choices")?;
        assert!(choices.len() <= 25);
        for c in choices {
            assert!(c.name.chars().count() <= 100);
        }
        if let Some(id) = expected_id {
            assert!(serde_json::to_string(choices)?.contains(id));
        } else {
            assert_eq!(
                choices,
                &Vec::<twilight_model::application::command::CommandOptionChoice>::new()
            );
        }
    }

    assert!(HelpCatalog::standard().search("", Locale::En, 100).len() <= 25);
    assert!(HelpModule::from_slug("Tickets").is_some());

    for legacy in ["ticket:open", "confirm:confirm", "legacy:123", ""] {
        let ix = make_component_ix(Some(100), 4, vec![], None, legacy, vec![]);
        let resp = dispatch_interaction(&ix, &cache, &deps, Locale::ZhCn, 1).await;
        let comps = assert_v2_response(&resp, Some(true))?;
        assert!(serde_json::to_string(comps)?.contains("/setup"));
    }

    let ov_ix = make_component_ix(Some(100), 4, vec![], None, CID_HELP_OVERVIEW, vec![]);
    let ov_resp = dispatch_interaction(&ov_ix, &cache, &deps, Locale::En, 1).await;
    assert_eq!(ov_resp.kind, InteractionResponseType::UpdateMessage);
    assert_v2_response(&ov_resp, Some(false))?;

    let help_btn = make_component_ix(Some(100), 4, vec![], None, CID_SETUP_HELP, vec![]);
    assert_v2_response(
        &dispatch_interaction(&help_btn, &cache, &deps, Locale::En, 1).await,
        Some(true),
    )?;
    let help_sel = make_component_ix(
        Some(100),
        4,
        vec![],
        None,
        CID_HELP_SELECT,
        vec!["ticket".to_owned()],
    );
    assert_v2_response(
        &dispatch_interaction(&help_sel, &cache, &deps, Locale::En, 1).await,
        Some(false),
    )?;
    Ok(())
}

#[test]
fn t8b_probe_i18n_keys_and_command_tree_parity() -> Result<(), Box<dyn std::error::Error>> {
    let translator = Translator::new()?;
    translator.verify_key_parity()?;

    let mut sample_args = FluentArgs::new();
    sample_args.set("guild", "Nebula");
    sample_args.set("user", "User");
    sample_args.set("locale", "es");
    sample_args.set("policy", "Strict Admin Only");
    sample_args.set("count", 2);
    sample_args.set("missing", "BAN_MEMBERS");
    sample_args.set("permission", "setup");
    sample_args.set("reason", "bad");
    sample_args.set("command", "foo");

    for locale in Locale::ALL {
        for key in [
            "setup-title",
            "setup-subtitle",
            "setup-saved",
            "setup-locale-updated",
            "setup-policy-updated",
            "setup-no-changes",
            "setup-btn-refresh",
            "setup-btn-toggle-policy",
            "setup-btn-doctor",
            "setup-btn-help",
            "setup-select-locale-placeholder",
            "setup-policy-admin-manage",
            "setup-policy-strict-admin",
            "setup-field-locale",
            "setup-field-policy",
            "setup-field-mod-role",
            "setup-field-audit-channel",
            "setup-field-welcome",
            "setup-field-goodbye",
            "setup-field-xp",
            "setup-field-tickets",
            "setup-field-daily",
            "setup-status-enabled",
            "setup-status-disabled",
            "setup-status-unset",
            "setup-preflight-ok",
            "setup-preflight-warn",
            "doctor-title",
            "doctor-subtitle",
            "doctor-all-ok",
            "doctor-issues-found",
            "doctor-field-locale",
            "doctor-field-db",
            "doctor-field-renderer",
            "doctor-field-modules",
            "doctor-field-permissions",
            "doctor-renderer-webp",
            "doctor-renderer-png",
            "doctor-perms-all-ok",
            "doctor-perms-missing",
            "info-server-title",
            "info-user-title",
            "info-bot-title",
            "help-title",
            "help-subtitle",
            "help-active-badge",
            "help-upcoming-badge",
            "help-unknown-command",
            "error-guild-only",
            "error-stale-component",
            "error-permission-denied",
            "error-invalid-input",
            "error-internal",
        ] {
            let rendered = translator.translate(locale, key, Some(&sample_args))?;
            assert!(!rendered.is_empty(), "empty translation for {locale}/{key}");
        }
    }

    for rel in [
        "../../locales/es/main.ftl",
        "../../locales/en/main.ftl",
        "../../locales/ja/main.ftl",
        "../../locales/zh-CN/main.ftl",
    ] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
        let raw = std::fs::read_to_string(path)?;
        assert!(!raw.contains('\u{2068}') && !raw.contains('\u{2069}'));
    }

    let cmds = registered_commands();
    let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "setup", "doctor", "info", "help", "config", "greeting", "mod", "ticket", "economy",
            "fun"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn t8b_probe_wiremock_rest_v2_and_timeout_bounds() -> Result<(), Box<dyn std::error::Error>> {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v10/channels/77/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "5001",
            "channel_id": "77",
            "author": {"id": "1", "username": "Nebulosa", "discriminator": "0000", "bot": true},
            "content": "",
            "timestamp": "2026-01-01T00:00:00.000000+00:00",
            "tts": false,
            "mention_everyone": false,
            "mentions": [],
            "mention_roles": [],
            "attachments": [],
            "embeds": [],
            "pinned": false,
            "type": 0,
            "flags": 32768
        })))
        .mount(&server)
        .await;

    let host = server.uri().trim_start_matches("http://").to_owned();
    let http = Arc::new(
        HttpClient::builder()
            .token("Bot verify-token".to_owned())
            .proxy(host, true)
            .ratelimiter(None)
            .build(),
    );
    let adapter = TwilightRestAdapter::new(http);
    let gid = nebulosa_domain::GuildId::new(10)?;
    let uid = nebulosa_domain::UserId::new(20)?;
    let cid = nebulosa_domain::ChannelId::new(77)?;

    assert!(adapter.apply_timeout(gid, uid, 0, "bad").await.is_err());
    assert!(
        adapter
            .apply_timeout(gid, uid, 28 * 24 * 3600 + 1, "too long")
            .await
            .is_err()
    );
    assert!(
        server
            .received_requests()
            .await
            .is_some_and(|reqs| reqs.is_empty()),
        "invalid timeout bounds must reject before hitting Discord REST"
    );

    let huge_text = "A".repeat(2_500);
    let _ = adapter.send_channel_message(gid, cid, &huge_text).await?;
    let png_card = RenderedCard {
        bytes: vec![0x89, b'P', b'N', b'G', 1, 2, 3, 4],
        format: CardFormat::Png,
    };
    let _ = adapter
        .send_rendered_card(
            cid,
            Some(&huge_text),
            &huge_text,
            &png_card,
            Some(&huge_text),
        )
        .await?;

    let reqs = server.received_requests().await.ok_or("reqs")?;
    assert_eq!(reqs.len(), 2);
    let json_msg: serde_json::Value = serde_json::from_slice(&reqs[0].body)?;
    assert_eq!(json_msg["flags"], 32768);
    assert!(json_msg["content"].is_null());
    assert!(json_msg["embeds"].is_null());
    let multipart = String::from_utf8_lossy(&reqs[1].body);
    assert!(multipart.contains("card.png"));
    assert!(multipart.contains("attachment://card.png"));
    assert!(multipart.contains("32768"));
    Ok(())
}
