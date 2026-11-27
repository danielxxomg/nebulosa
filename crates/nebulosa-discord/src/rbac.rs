//! Unified Discord RBAC extraction (`ActorAuthority`) and bot-permission preflight.

use std::fmt::Write as _;

use nebulosa_domain::{ActorAuthority, RoleId, UserId};
use twilight_cache_inmemory::DefaultInMemoryCache;
use twilight_model::application::interaction::Interaction;
use twilight_model::guild::Permissions;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, GuildMarker, RoleMarker};
use twilight_util::permission_calculator::PermissionCalculator;

use crate::DiscordError;

/// The 9 guild/channel Discord permissions verified during `/setup` and `/doctor` preflight.
pub const REQUIRED_BOT_PERMISSIONS: [BotPermissionSpec; 9] = [
    BotPermissionSpec {
        key: "VIEW_CHANNEL",
        label: "View Channels",
        permission: Permissions::VIEW_CHANNEL,
    },
    BotPermissionSpec {
        key: "SEND_MESSAGES",
        label: "Send Messages",
        permission: Permissions::SEND_MESSAGES,
    },
    BotPermissionSpec {
        key: "EMBED_LINKS",
        label: "Embed Links",
        permission: Permissions::EMBED_LINKS,
    },
    BotPermissionSpec {
        key: "ATTACH_FILES",
        label: "Attach Files",
        permission: Permissions::ATTACH_FILES,
    },
    BotPermissionSpec {
        key: "MANAGE_CHANNELS",
        label: "Manage Channels",
        permission: Permissions::MANAGE_CHANNELS,
    },
    BotPermissionSpec {
        key: "MANAGE_ROLES",
        label: "Manage Roles",
        permission: Permissions::MANAGE_ROLES,
    },
    BotPermissionSpec {
        key: "MODERATE_MEMBERS",
        label: "Moderate Members (Timeout)",
        permission: Permissions::MODERATE_MEMBERS,
    },
    BotPermissionSpec {
        key: "KICK_MEMBERS",
        label: "Kick Members",
        permission: Permissions::KICK_MEMBERS,
    },
    BotPermissionSpec {
        key: "BAN_MEMBERS",
        label: "Ban Members",
        permission: Permissions::BAN_MEMBERS,
    },
];

/// Metadata for a single required Discord bot permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotPermissionSpec {
    /// Canonical uppercase Discord permission flag identifier.
    pub key: &'static str,
    /// Human-readable diagnostic label.
    pub label: &'static str,
    /// Bitflag required.
    pub permission: Permissions,
}

/// Evaluation result for a single required Discord bot permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotPermissionCheck {
    /// Specification checked.
    pub spec: BotPermissionSpec,
    /// Whether the bot effectively holds this permission.
    pub granted: bool,
}

/// Aggregated bot-permission preflight summary for `/setup` and `/doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPermissionReport {
    /// Whether the bot holds `ADMINISTRATOR`.
    pub has_administrator: bool,
    /// Ordered evaluation of all 9 required permissions.
    pub checks: Vec<BotPermissionCheck>,
}

impl BotPermissionReport {
    /// Returns `true` when all 9 required permissions are granted.
    #[must_use]
    pub fn all_granted(&self) -> bool {
        self.checks.iter().all(|c| c.granted)
    }

    /// Number of missing required permissions.
    #[must_use]
    pub fn missing_count(&self) -> usize {
        self.checks.iter().filter(|c| !c.granted).count()
    }

    /// Names of missing permissions for diagnostic rendering.
    #[must_use]
    pub fn missing_names(&self) -> Vec<&'static str> {
        self.checks
            .iter()
            .filter(|c| !c.granted)
            .map(|c| c.spec.key)
            .collect()
    }

    /// Formats compact diagnostic lines (`✅` / `⚠️`) suitable for Components V2 `TextDisplay`.
    #[must_use]
    pub fn format_diagnostic_lines(&self) -> String {
        let mut out = String::new();
        for check in &self.checks {
            let icon = if check.granted { "✅" } else { "⚠️" };
            let _ = writeln!(out, "{icon} `{}` — {}", check.spec.key, check.spec.label);
        }
        out.trim_end().to_owned()
    }
}

/// Extracts [`ActorAuthority`] from a Discord guild interaction and [`DefaultInMemoryCache`].
///
/// # Errors
///
/// Returns [`DiscordError::GuildOnly`] if invoked outside a guild or
/// [`DiscordError::MissingMember`] if member/user metadata is absent.
pub fn extract_actor_authority(
    interaction: &Interaction,
    cache: &DefaultInMemoryCache,
) -> Result<ActorAuthority, DiscordError> {
    let guild_id = interaction.guild_id.ok_or(DiscordError::GuildOnly)?;
    let member = interaction
        .member
        .as_ref()
        .ok_or(DiscordError::MissingMember)?;
    let tw_user_id = interaction.author_id().ok_or(DiscordError::MissingMember)?;
    let user_id = UserId::new(tw_user_id.get())?;

    let is_guild_owner = cache
        .guild(guild_id)
        .is_some_and(|guild| guild.owner_id() == tw_user_id);

    let effective_perms = if is_guild_owner {
        Permissions::all()
    } else if let Some(member_perms) = member.permissions {
        // Discord attaches authoritative interaction-time permissions on guild interactions;
        // never override them with potentially stale cache entries after a role demotion.
        member_perms
    } else {
        let everyone_id: Id<RoleMarker> = guild_id.cast();
        if let Some(everyone_role) = cache.role(everyone_id) {
            let assigned: Vec<(Id<RoleMarker>, Permissions)> = member
                .roles
                .iter()
                .filter_map(|rid| cache.role(*rid).map(|r| (*rid, r.permissions)))
                .collect();
            let calc = PermissionCalculator::new(
                guild_id,
                tw_user_id,
                everyone_role.permissions,
                &assigned,
            );
            calc.root()
        } else {
            Permissions::empty()
        }
    };

    let highest_role_position = member
        .roles
        .iter()
        .filter_map(|rid| cache.role(*rid).map(|r| r.position))
        .max()
        .unwrap_or(0);

    let role_ids = member
        .roles
        .iter()
        .filter_map(|rid| RoleId::new(rid.get()).ok())
        .collect();

    let is_administrator = is_guild_owner || effective_perms.contains(Permissions::ADMINISTRATOR);
    let has_manage_guild =
        is_guild_owner || is_administrator || effective_perms.contains(Permissions::MANAGE_GUILD);

    Ok(ActorAuthority {
        user_id,
        is_guild_owner,
        is_administrator,
        has_manage_guild,
        highest_role_position,
        role_ids,
    })
}

/// Resolves the bot's effective [`Permissions`] for `guild_id` / `channel_id`,
/// preferring `DefaultInMemoryCache` permission calculation and falling back to
/// `interaction.app_permissions` or cached guild permissions.
#[must_use]
pub fn resolve_bot_permissions(
    interaction: Option<&Interaction>,
    cache: &DefaultInMemoryCache,
    guild_id: Id<GuildMarker>,
    channel_id: Option<Id<ChannelMarker>>,
) -> Permissions {
    if let Some(bot_id) = cache.current_user().map(|u| u.id) {
        if let Some(cid) = channel_id
            && let Ok(perms) = cache.permissions().in_channel(bot_id, cid)
        {
            return perms;
        }
        if let Ok(perms) = cache.permissions().root(bot_id, guild_id) {
            return perms;
        }
    }

    interaction
        .and_then(|ix| ix.app_permissions)
        .or_else(|| cache.guild(guild_id).and_then(|g| g.permissions()))
        .unwrap_or_else(Permissions::empty)
}

/// Evaluates all 9 required bot permissions against `effective`.
#[must_use]
pub fn evaluate_bot_permissions(effective: Permissions) -> BotPermissionReport {
    let has_administrator = effective.contains(Permissions::ADMINISTRATOR);
    let checks = REQUIRED_BOT_PERMISSIONS
        .iter()
        .copied()
        .map(|spec| BotPermissionCheck {
            spec,
            granted: has_administrator || effective.contains(spec.permission),
        })
        .collect();
    BotPermissionReport {
        has_administrator,
        checks,
    }
}

#[cfg(test)]
mod tests {
    use twilight_model::channel::ChannelType;
    use twilight_model::gateway::payload::incoming::GuildCreate;
    use twilight_model::guild::{
        AfkTimeout, DefaultMessageNotificationLevel, ExplicitContentFilter, Guild, Member,
        MemberFlags, MfaLevel, NSFWLevel, PartialMember, PremiumTier, Role, RoleColors, RoleFlags,
        SystemChannelFlags, VerificationLevel,
    };
    use twilight_model::id::Id;
    use twilight_model::oauth::ApplicationIntegrationMap;
    use twilight_model::user::{CurrentUser, User, UserFlags};
    use twilight_model::util::Timestamp;

    use super::*;
    use crate::default_cache;

    fn dummy_user(id: u64, bot: bool) -> User {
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
            global_name: Some("Tester".to_owned()),
            id: Id::new(id),
            locale: None,
            mfa_enabled: None,
            name: format!("user_{id}"),
            premium_type: None,
            primary_guild: None,
            public_flags: None,
            system: None,
            verified: None,
        }
    }

    fn dummy_role(id: u64, position: i64, permissions: Permissions) -> Role {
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

    fn dummy_member(user: User, roles: Vec<Id<RoleMarker>>) -> Member {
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
        let cache = default_cache();
        let guild_id = Id::new(100);
        let owner_id = Id::new(1);
        let bot_id = Id::new(999);

        let everyone = dummy_role(
            100,
            0,
            Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
        );
        let mod_role = dummy_role(101, 10, Permissions::MANAGE_GUILD);
        let admin_role = dummy_role(102, 20, Permissions::ADMINISTRATOR);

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
            id: guild_id,
            joined_at: None,
            large: false,
            max_members: None,
            max_presences: None,
            max_stage_video_channel_users: None,
            max_video_channel_users: None,
            member_count: Some(42),
            members: vec![
                dummy_member(dummy_user(1, false), Vec::new()),
                dummy_member(dummy_user(2, false), vec![Id::new(101)]),
                dummy_member(dummy_user(3, false), vec![Id::new(102)]),
                dummy_member(dummy_user(999, true), vec![Id::new(101)]),
            ],
            mfa_level: MfaLevel::None,
            name: "Nebula Test".to_owned(),
            nsfw_level: NSFWLevel::Default,
            owner_id,
            owner: None,
            permissions: Some(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES),
            preferred_locale: "en-US".to_owned(),
            premium_progress_bar_enabled: false,
            premium_subscription_count: Some(0),
            premium_tier: PremiumTier::None,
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
        };

        cache.update(&GuildCreate::Available(guild));
        cache.update(&twilight_model::gateway::payload::incoming::Ready {
            application: twilight_model::oauth::PartialApplication {
                flags: twilight_model::oauth::ApplicationFlags::empty(),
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
                id: bot_id,
                locale: None,
                mfa_enabled: false,
                name: "Nebulosa".to_owned(),
                premium_type: None,
                public_flags: None,
                verified: Some(true),
            },
            version: 10,
        });
        let _ = ChannelType::GuildText;
        cache
    }

    fn make_guild_interaction(
        guild_id: u64,
        user_id: u64,
        roles: Vec<u64>,
        perms: Option<Permissions>,
        app_perms: Option<Permissions>,
    ) -> Interaction {
        Interaction {
            app_permissions: app_perms,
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
            data: None,
            entitlements: Vec::new(),
            guild: None,
            guild_id: Some(Id::new(guild_id)),
            guild_locale: Some("en-US".to_owned()),
            id: Id::new(1),
            kind: twilight_model::application::interaction::InteractionType::ApplicationCommand,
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
                permissions: perms,
                premium_since: None,
                roles: roles.into_iter().map(Id::new).collect(),
                user: Some(dummy_user(user_id, false)),
            }),
            message: None,
            token: "tok".to_owned(),
            user: None,
        }
    }

    #[test]
    fn extracts_owner_admin_and_manage_guild_authorities() -> Result<(), Box<dyn std::error::Error>>
    {
        let cache = seed_cache();

        let owner_ix = make_guild_interaction(100, 1, vec![], None, None);
        let owner_auth = extract_actor_authority(&owner_ix, &cache)?;
        assert!(owner_auth.is_guild_owner);
        assert!(owner_auth.is_administrator);
        assert!(owner_auth.has_manage_guild);

        let manager_ix = make_guild_interaction(100, 2, vec![101], None, None);
        let manager_auth = extract_actor_authority(&manager_ix, &cache)?;
        assert!(!manager_auth.is_guild_owner);
        assert!(!manager_auth.is_administrator);
        assert!(manager_auth.has_manage_guild);
        assert_eq!(manager_auth.highest_role_position, 10);
        assert_eq!(manager_auth.role_ids, vec![RoleId::new(101)?]);

        let admin_ix = make_guild_interaction(100, 3, vec![102], None, None);
        let admin_auth = extract_actor_authority(&admin_ix, &cache)?;
        assert!(admin_auth.is_administrator);
        assert_eq!(admin_auth.highest_role_position, 20);

        // Cold cache fallback still respects member.permissions.
        let empty_cache = default_cache();
        let fallback_ix = make_guild_interaction(
            100,
            77,
            vec![101],
            Some(Permissions::MANAGE_GUILD),
            Some(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES),
        );
        let fallback_auth = extract_actor_authority(&fallback_ix, &empty_cache)?;
        assert!(fallback_auth.has_manage_guild);
        assert!(!fallback_auth.is_administrator);
        let bot_perms =
            resolve_bot_permissions(Some(&fallback_ix), &empty_cache, Id::new(100), None);
        assert!(bot_perms.contains(Permissions::SEND_MESSAGES));
        Ok(())
    }

    #[test]
    fn bot_permission_preflight_evaluates_all_nine_permissions() {
        let full = evaluate_bot_permissions(Permissions::ADMINISTRATOR);
        assert!(full.has_administrator);
        assert!(full.all_granted());
        assert_eq!(full.checks.len(), 9);
        assert_eq!(full.missing_count(), 0);

        let partial = evaluate_bot_permissions(
            Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES | Permissions::EMBED_LINKS,
        );
        assert!(!partial.all_granted());
        assert_eq!(partial.missing_count(), 6);
        assert!(partial.missing_names().contains(&"BAN_MEMBERS"));
        assert!(partial.missing_names().contains(&"ATTACH_FILES"));
        assert!(
            partial
                .format_diagnostic_lines()
                .contains("⚠️ `BAN_MEMBERS`")
        );
    }
}
