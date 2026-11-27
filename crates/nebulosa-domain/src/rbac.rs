//! Unified role-based access control and moderation target validation.

use std::collections::BTreeMap;

use crate::{DomainError, RoleId, UserId};

/// Configurable permission keys matching the 7 core Nebulosa capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PermissionKey {
    /// Issue and retract member warnings (`moderation.warn`).
    ModerationWarn,
    /// Timeout/mute and unmute members (`moderation.mute`).
    ModerationMute,
    /// Kick members (`moderation.kick`).
    ModerationKick,
    /// Ban, tempban, and unban members (`moderation.ban`).
    ModerationBan,
    /// Claim, transfer, unclaim, close, reopen, and manage tickets (`tickets.manage`).
    TicketsManage,
    /// Manage guild economy balances and XP settings (`economy.manage`).
    EconomyManage,
    /// Configure welcome and goodbye modules (`greeting.manage`).
    GreetingManage,
}

impl PermissionKey {
    /// All seven domain permission keys.
    pub const ALL: [Self; 7] = [
        Self::ModerationWarn,
        Self::ModerationMute,
        Self::ModerationKick,
        Self::ModerationBan,
        Self::TicketsManage,
        Self::EconomyManage,
        Self::GreetingManage,
    ];

    /// Canonical dot-separated string key.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ModerationWarn => "moderation.warn",
            Self::ModerationMute => "moderation.mute",
            Self::ModerationKick => "moderation.kick",
            Self::ModerationBan => "moderation.ban",
            Self::TicketsManage => "tickets.manage",
            Self::EconomyManage => "economy.manage",
            Self::GreetingManage => "greeting.manage",
        }
    }

    /// Parses a canonical permission key string.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::Validation`] if `raw` does not match one of the 7 keys.
    pub fn from_key(raw: &str) -> Result<Self, DomainError> {
        match raw.trim() {
            "moderation.warn" => Ok(Self::ModerationWarn),
            "moderation.mute" => Ok(Self::ModerationMute),
            "moderation.kick" => Ok(Self::ModerationKick),
            "moderation.ban" => Ok(Self::ModerationBan),
            "tickets.manage" => Ok(Self::TicketsManage),
            "economy.manage" => Ok(Self::EconomyManage),
            "greeting.manage" => Ok(Self::GreetingManage),
            other => Err(DomainError::Validation(format!(
                "unknown permission key: {other}"
            ))),
        }
    }

    /// Returns `true` when this permission belongs to moderation and falls back
    /// to the configured guild moderator role when no key-specific roles exist.
    #[must_use]
    pub const fn is_moderation(self) -> bool {
        matches!(
            self,
            Self::ModerationWarn
                | Self::ModerationMute
                | Self::ModerationKick
                | Self::ModerationBan
        )
    }
}

/// Authority context of the invoking guild member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActorAuthority {
    /// Invoker user ID.
    pub user_id: UserId,
    /// Whether the invoker is the Discord guild owner.
    pub is_guild_owner: bool,
    /// Whether the invoker holds Discord's `ADMINISTRATOR` permission.
    pub is_administrator: bool,
    /// Whether the invoker holds Discord's `MANAGE_GUILD` permission.
    pub has_manage_guild: bool,
    /// Highest Discord role position held by the invoker.
    pub highest_role_position: i64,
    /// Role IDs assigned to the invoker in the guild.
    pub role_ids: Vec<RoleId>,
}

/// Target member metadata for moderation hierarchy and bot-exclusion checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModerationTarget {
    /// Target user ID.
    pub user_id: UserId,
    /// Whether the target account is a Discord bot.
    pub is_bot: bool,
    /// Whether the target is the guild owner.
    pub is_guild_owner: bool,
    /// Highest Discord role position held by the target.
    pub highest_role_position: i64,
}

/// Policy controlling who may run guild setup/configuration commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SetupPolicy {
    /// Allow guild owner, `ADMINISTRATOR`, or `MANAGE_GUILD` (default).
    #[default]
    AdminOrManageServer,
    /// Allow only guild owner or `ADMINISTRATOR`.
    StrictAdminOnly,
}

/// Evaluates whether `actor` holds `key` under the guild's role matrix.
///
/// Administrators and guild owners always pass. If `permission_roles` defines a
/// non-empty role list for `key`, membership in at least one listed role is
/// required. Otherwise, moderation keys fall back to `moderator_role_id`, while
/// non-moderation keys deny access when unassigned.
///
/// # Errors
///
/// Returns [`DomainError::PermissionDenied`] when the actor is unauthorized.
pub fn authorize_permission(
    actor: &ActorAuthority,
    key: PermissionKey,
    moderator_role_id: Option<RoleId>,
    permission_roles: &BTreeMap<PermissionKey, Vec<RoleId>>,
) -> Result<(), DomainError> {
    if actor.is_guild_owner || actor.is_administrator {
        return Ok(());
    }

    if let Some(explicit_roles) = permission_roles.get(&key)
        && !explicit_roles.is_empty()
    {
        return if actor.role_ids.iter().any(|r| explicit_roles.contains(r)) {
            Ok(())
        } else {
            Err(DomainError::PermissionDenied(key.as_str()))
        };
    }

    if key.is_moderation()
        && let Some(mod_role) = moderator_role_id
        && actor.role_ids.contains(&mod_role)
    {
        return Ok(());
    }

    Err(DomainError::PermissionDenied(key.as_str()))
}

/// Evaluates whether `actor` can administer guild configuration under `policy`.
///
/// # Errors
///
/// Returns [`DomainError::PermissionDenied`] when the actor lacks authority.
pub const fn authorize_setup(
    actor: &ActorAuthority,
    policy: SetupPolicy,
) -> Result<(), DomainError> {
    if actor.is_guild_owner || actor.is_administrator {
        return Ok(());
    }
    match policy {
        SetupPolicy::AdminOrManageServer if actor.has_manage_guild => Ok(()),
        SetupPolicy::AdminOrManageServer | SetupPolicy::StrictAdminOnly => {
            Err(DomainError::PermissionDenied("setup"))
        }
    }
}

/// Validates that a moderation action against `target` is safe and permitted.
///
/// Blocks self-moderation, targeting the bot itself, targeting ANY other bot
/// (`is_bot == true`), targeting the guild owner, and acting on equal or higher
/// role hierarchy (with guild-owner override over actor-vs-target hierarchy).
///
/// # Errors
///
/// Returns [`DomainError::Validation`] describing why the target is blocked.
pub fn validate_moderation_target(
    actor: &ActorAuthority,
    bot_user_id: UserId,
    bot_highest_role_position: i64,
    target: &ModerationTarget,
) -> Result<(), DomainError> {
    if target.user_id == actor.user_id {
        return Err(DomainError::Validation(
            "cannot apply moderation action to yourself".to_owned(),
        ));
    }
    if target.user_id == bot_user_id {
        return Err(DomainError::Validation(
            "cannot apply moderation action to the bot itself".to_owned(),
        ));
    }
    if target.is_bot {
        return Err(DomainError::Validation(
            "cannot apply moderation action to another bot".to_owned(),
        ));
    }
    if target.is_guild_owner {
        return Err(DomainError::Validation(
            "cannot apply moderation action to the guild owner".to_owned(),
        ));
    }
    if target.highest_role_position >= bot_highest_role_position {
        return Err(DomainError::Validation(
            "target role is equal to or higher than the bot's highest role".to_owned(),
        ));
    }
    if !actor.is_guild_owner && target.highest_role_position >= actor.highest_role_position {
        return Err(DomainError::Validation(
            "target role is equal to or higher than the moderator's highest role".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_actor(
        uid: u64,
        highest_role: i64,
        roles: Vec<RoleId>,
    ) -> Result<ActorAuthority, DomainError> {
        Ok(ActorAuthority {
            user_id: UserId::new(uid)?,
            is_guild_owner: false,
            is_administrator: false,
            has_manage_guild: false,
            highest_role_position: highest_role,
            role_ids: roles,
        })
    }

    #[test]
    fn permission_matrix_and_setup_policies_enforce_rbac() -> Result<(), DomainError> {
        for key in PermissionKey::ALL {
            assert_eq!(PermissionKey::from_key(key.as_str())?, key);
        }

        let mod_role = RoleId::new(100)?;
        let ticket_role = RoleId::new(200)?;
        let mut grants = BTreeMap::new();
        grants.insert(PermissionKey::TicketsManage, vec![ticket_role]);

        let mod_actor = make_actor(10, 20, vec![mod_role])?;
        authorize_permission(
            &mod_actor,
            PermissionKey::ModerationWarn,
            Some(mod_role),
            &grants,
        )?;
        assert!(matches!(
            authorize_permission(
                &mod_actor,
                PermissionKey::TicketsManage,
                Some(mod_role),
                &grants,
            ),
            Err(DomainError::PermissionDenied("tickets.manage"))
        ));
        assert!(matches!(
            authorize_permission(
                &mod_actor,
                PermissionKey::GreetingManage,
                Some(mod_role),
                &grants,
            ),
            Err(DomainError::PermissionDenied("greeting.manage"))
        ));

        let mut explicit_mod = BTreeMap::new();
        let warn_role = RoleId::new(101)?;
        explicit_mod.insert(PermissionKey::ModerationWarn, vec![warn_role]);
        assert!(matches!(
            authorize_permission(
                &mod_actor,
                PermissionKey::ModerationWarn,
                Some(mod_role),
                &explicit_mod,
            ),
            Err(DomainError::PermissionDenied("moderation.warn"))
        ));

        let mut manager = make_actor(11, 5, vec![])?;
        manager.has_manage_guild = true;
        authorize_setup(&manager, SetupPolicy::AdminOrManageServer)?;
        assert!(matches!(
            authorize_setup(&manager, SetupPolicy::StrictAdminOnly),
            Err(DomainError::PermissionDenied("setup"))
        ));

        let mut admin = make_actor(12, 5, vec![])?;
        admin.is_administrator = true;
        authorize_permission(&admin, PermissionKey::EconomyManage, None, &grants)?;
        authorize_setup(&admin, SetupPolicy::StrictAdminOnly)?;
        Ok(())
    }

    #[test]
    fn moderation_target_blocks_self_bots_and_hierarchy_with_owner_override()
    -> Result<(), DomainError> {
        let actor = make_actor(10, 50, vec![])?;
        let bot_id = UserId::new(999)?;
        let bot_pos = 80;

        let self_target = ModerationTarget {
            user_id: actor.user_id,
            is_bot: false,
            is_guild_owner: false,
            highest_role_position: 10,
        };
        assert!(validate_moderation_target(&actor, bot_id, bot_pos, &self_target).is_err());

        let bot_self = ModerationTarget {
            user_id: bot_id,
            is_bot: true,
            is_guild_owner: false,
            highest_role_position: bot_pos,
        };
        assert!(validate_moderation_target(&actor, bot_id, bot_pos, &bot_self).is_err());

        let other_bot = ModerationTarget {
            user_id: UserId::new(888)?,
            is_bot: true,
            is_guild_owner: false,
            highest_role_position: 1,
        };
        assert!(validate_moderation_target(&actor, bot_id, bot_pos, &other_bot).is_err());

        let owner_target = ModerationTarget {
            user_id: UserId::new(1)?,
            is_bot: false,
            is_guild_owner: true,
            highest_role_position: 10,
        };
        assert!(validate_moderation_target(&actor, bot_id, bot_pos, &owner_target).is_err());

        let equal_actor_target = ModerationTarget {
            user_id: UserId::new(20)?,
            is_bot: false,
            is_guild_owner: false,
            highest_role_position: 50,
        };
        assert!(validate_moderation_target(&actor, bot_id, bot_pos, &equal_actor_target).is_err());

        let mut owner_actor = make_actor(1, 5, vec![])?;
        owner_actor.is_guild_owner = true;
        validate_moderation_target(&owner_actor, bot_id, bot_pos, &equal_actor_target)?;

        let above_bot = ModerationTarget {
            user_id: UserId::new(21)?,
            is_bot: false,
            is_guild_owner: false,
            highest_role_position: 80,
        };
        assert!(validate_moderation_target(&owner_actor, bot_id, bot_pos, &above_bot).is_err());
        Ok(())
    }
}
