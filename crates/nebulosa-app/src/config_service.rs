//! Guild configuration use-case service with L1 cache read-through and RBAC enforcement.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};

use nebulosa_domain::{
    ActorAuthority, ChannelId, DomainError, GuildConfig, GuildId, LevelRoleMode, LevelRoleTier,
    Locale, PermissionKey, RoleId, XpConfig, authorize_permission, authorize_setup,
};

use crate::{AppError, GuildConfigRepo, NebulosaCaches};

/// Granular XP and level-role configuration patch for [`GuildConfigService::update_xp_config`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UpdateXpConfigInput {
    /// Optional toggle enabling or disabling message XP awards.
    pub enabled: Option<bool>,
    /// Optional XP awarded per eligible message (`>= 1`).
    pub xp_per_message: Option<u32>,
    /// Optional per-member cooldown in seconds between XP awards.
    pub cooldown_secs: Option<u64>,
    /// Optional minimum trimmed character length required to earn XP.
    pub min_chars: Option<usize>,
    /// Optional base XP threshold for level 1 (`>= 1`).
    pub base_xp: Option<u64>,
    /// Optional level-up notification channel (`Some(Some(id))` sets, `Some(None)` clears).
    pub notify_channel: Option<Option<ChannelId>>,
    /// Optional ignored-channel toggle (`(channel_id, true)` adds, `(channel_id, false)` removes).
    pub ignore_channel: Option<(ChannelId, bool)>,
    /// When `true`, clears all ignored channels before applying `ignore_channel`.
    pub clear_ignored_channels: bool,
    /// Optional level-role assignment mode (`HighestOnly` or `Cumulative`).
    pub level_role_mode: Option<LevelRoleMode>,
    /// Optional level-role tier change (`(level, role_id, true)` adds/replaces sorted by `level`,
    /// `(level, role_id, false)` removes matching tier).
    pub level_role: Option<(u32, RoleId, bool)>,
}

type GuildLockMap = Arc<StdMutex<HashMap<GuildId, Arc<tokio::sync::Mutex<()>>>>>;

/// Application service managing guild configuration persistence, L1 caching,
/// and domain [`authorize_setup`] enforcement.
#[derive(Clone)]
pub struct GuildConfigService {
    repo: Arc<dyn GuildConfigRepo>,
    caches: NebulosaCaches,
    guild_locks: GuildLockMap,
}

impl std::fmt::Debug for GuildConfigService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GuildConfigService")
            .field("caches", &self.caches)
            .finish_non_exhaustive()
    }
}

impl GuildConfigService {
    /// Creates a new [`GuildConfigService`] backed by `repo` and `caches`.
    #[must_use]
    pub fn new(repo: Arc<dyn GuildConfigRepo>, caches: NebulosaCaches) -> Self {
        Self {
            repo,
            caches,
            guild_locks: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    fn guild_lock(&self, guild_id: GuildId) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self
            .guild_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if map.len() > 256 {
            map.retain(|_, lock| Arc::strong_count(lock) > 1);
        }
        Arc::clone(
            map.entry(guild_id)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    /// Returns a reference to the underlying L1 caches.
    #[must_use]
    pub const fn caches(&self) -> &NebulosaCaches {
        &self.caches
    }

    /// Reads the guild configuration from L1 cache or repository, returning
    /// production defaults when no record has been saved yet.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if reading from the repository fails.
    pub async fn get_or_default(&self, guild_id: GuildId) -> Result<GuildConfig, AppError> {
        if let Some(cached) = self.caches.get_guild_config(guild_id).await {
            return Ok((*cached).clone());
        }
        let config = self
            .repo
            .get_guild_config(guild_id)
            .await?
            .unwrap_or_else(|| GuildConfig::new(guild_id));
        self.caches.insert_guild_config(config.clone()).await;
        Ok(config)
    }

    /// Resolves the active [`Locale`] for `guild_id` via L1 read-through.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if loading the guild configuration fails.
    pub async fn get_locale(&self, guild_id: GuildId) -> Result<Locale, AppError> {
        Ok(self.get_or_default(guild_id).await?.locale)
    }

    /// Loads `guild_id`'s configuration after verifying `actor` satisfies its
    /// configured [`nebulosa_domain::SetupPolicy`].
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Domain`] (`PermissionDenied`) if unauthorized, or
    /// repository errors.
    pub async fn authorize_view(
        &self,
        actor: &ActorAuthority,
        guild_id: GuildId,
    ) -> Result<GuildConfig, AppError> {
        let cfg = self.get_or_default(guild_id).await?;
        authorize_setup(actor, cfg.setup_policy)?;
        Ok(cfg)
    }

    /// Validates, authorizes against the guild's existing `SetupPolicy`, persists
    /// `config` via [`GuildConfigRepo::upsert_guild_config`], and refreshes L1 cache.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, domain validation failure, or
    /// storage write error.
    pub async fn save_authorized(
        &self,
        actor: &ActorAuthority,
        config: GuildConfig,
    ) -> Result<GuildConfig, AppError> {
        let lock = self.guild_lock(config.guild_id);
        let _guard = lock.lock().await;
        let existing = self.get_or_default(config.guild_id).await?;
        authorize_setup(actor, existing.setup_policy)?;
        config.validate()?;
        self.repo.upsert_guild_config(&config).await?;
        self.caches.invalidate_guild_config(config.guild_id).await;
        self.caches.insert_guild_config(config.clone()).await;
        Ok(config)
    }

    /// Atomically loads, authorizes, mutates, validates, persists, and refreshes
    /// L1 cache for `guild_id` serialized by a per-guild async lock.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, domain validation failure, or
    /// storage error.
    pub async fn update_authorized<F>(
        &self,
        actor: &ActorAuthority,
        guild_id: GuildId,
        mutate: F,
    ) -> Result<GuildConfig, AppError>
    where
        F: FnOnce(&mut GuildConfig) -> Result<(), DomainError>,
    {
        let lock = self.guild_lock(guild_id);
        let _guard = lock.lock().await;
        let mut config = self.get_or_default(guild_id).await?;
        authorize_setup(actor, config.setup_policy)?;
        mutate(&mut config)?;
        self.commit_update(config).await
    }

    /// Atomically loads, authorizes against `key` ([`authorize_permission`]), mutates,
    /// validates, persists, and refreshes L1 cache for `guild_id` serialized by a
    /// per-guild async lock.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, domain validation failure, or
    /// storage error.
    pub async fn update_with_permission<F>(
        &self,
        actor: &ActorAuthority,
        guild_id: GuildId,
        key: PermissionKey,
        mutate: F,
    ) -> Result<GuildConfig, AppError>
    where
        F: FnOnce(&mut GuildConfig) -> Result<(), DomainError>,
    {
        let lock = self.guild_lock(guild_id);
        let _guard = lock.lock().await;
        let mut config = self.get_or_default(guild_id).await?;
        authorize_permission(
            actor,
            key,
            config.moderator_role_id,
            &config.permission_roles,
        )?;
        mutate(&mut config)?;
        self.commit_update(config).await
    }

    async fn commit_update(&self, config: GuildConfig) -> Result<GuildConfig, AppError> {
        config.validate()?;
        self.repo.upsert_guild_config(&config).await?;
        self.caches.invalidate_guild_config(config.guild_id).await;
        self.caches.insert_guild_config(config.clone()).await;
        Ok(config)
    }

    /// Updates automatic warning escalation thresholds via [`Self::update_authorized`].
    ///
    /// Pass `Some(None)` to clear an optional threshold (`mute_at`, `kick_at`, `ban_at`).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, domain threshold validation failure
    /// (such as out-of-order thresholds or zero duration), or storage failure.
    pub async fn update_warn_thresholds(
        &self,
        actor: &ActorAuthority,
        guild_id: GuildId,
        mute_at: Option<Option<u32>>,
        mute_duration_secs: Option<u64>,
        kick_at: Option<Option<u32>>,
        ban_at: Option<Option<u32>>,
    ) -> Result<GuildConfig, AppError> {
        self.update_authorized(actor, guild_id, |cfg| {
            if let Some(mute) = mute_at {
                cfg.warn_thresholds.mute_at = mute;
            }
            if let Some(duration) = mute_duration_secs {
                if duration == 0 {
                    return Err(DomainError::Validation(
                        "mute_duration_secs must be > 0".to_owned(),
                    ));
                }
                cfg.warn_thresholds.mute_duration_secs = duration;
            }
            if let Some(kick) = kick_at {
                cfg.warn_thresholds.kick_at = kick;
            }
            if let Some(ban) = ban_at {
                cfg.warn_thresholds.ban_at = ban;
            }
            Ok(())
        })
        .await
    }

    /// Adds, removes, or clears explicit role overrides for `key` via [`Self::update_authorized`].
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, missing `role_id` for add/remove,
    /// or storage failure.
    pub async fn set_permission_role(
        &self,
        actor: &ActorAuthority,
        guild_id: GuildId,
        key: PermissionKey,
        role_id: Option<RoleId>,
        remove: bool,
        clear_all: bool,
    ) -> Result<GuildConfig, AppError> {
        self.update_authorized(actor, guild_id, |cfg| {
            if clear_all {
                cfg.permission_roles.remove(&key);
                return Ok(());
            }
            let target_role = role_id.ok_or_else(|| {
                DomainError::Validation("role_id is required for add or remove".to_owned())
            })?;
            if remove {
                if let Some(roles) = cfg.permission_roles.get_mut(&key) {
                    roles.retain(|&existing| existing != target_role);
                    if roles.is_empty() {
                        cfg.permission_roles.remove(&key);
                    }
                }
            } else {
                let roles = cfg.permission_roles.entry(key).or_default();
                if !roles.contains(&target_role) {
                    roles.push(target_role);
                }
            }
            Ok(())
        })
        .await
    }

    /// Updates XP, anti-spam, notification, ignored-channel, and level-role settings
    /// via [`Self::update_authorized`].
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, invalid XP values (`xp_per_message == 0`,
    /// `base_xp == 0`, or level-role `level == 0`), or storage failure.
    pub async fn update_xp_config(
        &self,
        actor: &ActorAuthority,
        guild_id: GuildId,
        input: UpdateXpConfigInput,
    ) -> Result<GuildConfig, AppError> {
        self.update_authorized(actor, guild_id, |cfg| apply_xp_patch(&mut cfg.xp, input))
            .await
    }

    /// Updates ticket inactivity timers, transcript retention days, and `daily_base_coins`
    /// via [`Self::update_authorized`].
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, domain validation failure
    /// (`TicketConfig::validate` or `daily_base_coins == 0`), or storage failure.
    pub async fn update_ticket_settings(
        &self,
        actor: &ActorAuthority,
        guild_id: GuildId,
        warn_inactive_hours: Option<u64>,
        close_inactive_hours: Option<u64>,
        retention_days: Option<u32>,
        daily_base_coins: Option<u64>,
    ) -> Result<GuildConfig, AppError> {
        self.update_authorized(actor, guild_id, |cfg| {
            if let Some(warn_hours) = warn_inactive_hours {
                cfg.tickets.warn_inactive_secs =
                    warn_hours.checked_mul(3_600).ok_or_else(|| {
                        DomainError::Validation("warn_inactive_hours overflow".to_owned())
                    })?;
            }
            if let Some(close_hours) = close_inactive_hours {
                cfg.tickets.close_inactive_secs =
                    close_hours.checked_mul(3_600).ok_or_else(|| {
                        DomainError::Validation("close_inactive_hours overflow".to_owned())
                    })?;
            }
            if let Some(days) = retention_days {
                cfg.tickets.retention_days = days;
            }
            if let Some(coins) = daily_base_coins {
                cfg.daily_base_coins = coins;
            }
            Ok(())
        })
        .await
    }

    /// Invalidates any L1 cached configuration for `guild_id`.
    pub async fn invalidate(&self, guild_id: GuildId) {
        self.caches.invalidate_guild_config(guild_id).await;
    }
}

fn apply_xp_patch(xp: &mut XpConfig, input: UpdateXpConfigInput) -> Result<(), DomainError> {
    if let Some(enabled) = input.enabled {
        xp.enabled = enabled;
    }
    if let Some(xp_per_message) = input.xp_per_message {
        if xp_per_message == 0 {
            return Err(DomainError::Validation(
                "xp_per_message must be >= 1".to_owned(),
            ));
        }
        xp.xp_per_message = xp_per_message;
    }
    if let Some(cooldown_secs) = input.cooldown_secs {
        xp.cooldown_secs = cooldown_secs;
    }
    if let Some(min_chars) = input.min_chars {
        xp.min_chars = min_chars;
    }
    if let Some(base_xp) = input.base_xp {
        if base_xp == 0 {
            return Err(DomainError::Validation("base_xp must be >= 1".to_owned()));
        }
        xp.base_xp = base_xp;
    }
    if let Some(notify_channel) = input.notify_channel {
        xp.notify_channel_id = notify_channel;
    }
    if input.clear_ignored_channels {
        xp.ignored_channels.clear();
    }
    if let Some((channel_id, add)) = input.ignore_channel {
        if add {
            xp.ignored_channels.insert(channel_id);
        } else {
            xp.ignored_channels.remove(&channel_id);
        }
    }
    if let Some(mode) = input.level_role_mode {
        xp.level_role_mode = mode;
    }
    if let Some((level, role_id, add)) = input.level_role {
        if level == 0 {
            return Err(DomainError::Validation(
                "level-role tier level must be >= 1".to_owned(),
            ));
        }
        if add {
            xp.level_roles.retain(|tier| tier.level != level);
            xp.level_roles.push(LevelRoleTier { level, role_id });
            xp.level_roles.sort_by_key(|tier| tier.level);
        } else {
            xp.level_roles
                .retain(|tier| !(tier.level == level && tier.role_id == role_id));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::future::Future;
    use std::pin::pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll, Waker};

    use nebulosa_domain::{RoleId, SetupPolicy, UserId};

    use super::*;
    use crate::BoxFuture;

    fn block_on<F: Future>(fut: F) -> F::Output {
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        let mut pinned = pin!(fut);
        loop {
            match pinned.as_mut().poll(&mut cx) {
                Poll::Ready(out) => return out,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }

    #[derive(Default)]
    struct MockGuildConfigRepo {
        store: Mutex<HashMap<GuildId, GuildConfig>>,
        reads: AtomicUsize,
        writes: AtomicUsize,
    }

    impl GuildConfigRepo for MockGuildConfigRepo {
        fn get_guild_config(
            &self,
            guild_id: GuildId,
        ) -> BoxFuture<'_, Result<Option<GuildConfig>, AppError>> {
            Box::pin(async move {
                self.reads.fetch_add(1, Ordering::SeqCst);
                let guard = self
                    .store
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
                    .store
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                guard.insert(config.guild_id, config.clone());
                Ok(())
            })
        }
    }

    fn make_actor(
        user_id: u64,
        is_guild_owner: bool,
        is_administrator: bool,
        has_manage_guild: bool,
    ) -> Result<ActorAuthority, DomainError> {
        Ok(ActorAuthority {
            user_id: UserId::new(user_id)?,
            is_guild_owner,
            is_administrator,
            has_manage_guild,
            highest_role_position: 10,
            role_ids: vec![RoleId::new(99)?],
        })
    }

    #[test]
    fn read_through_cache_and_invalidation_work() -> Result<(), Box<dyn std::error::Error>> {
        let repo = Arc::new(MockGuildConfigRepo::default());
        let caches = NebulosaCaches::new(16, 16);
        let svc = GuildConfigService::new(repo.clone(), caches);
        let gid = GuildId::new(777)?;

        block_on(async {
            let first = svc.get_or_default(gid).await?;
            assert_eq!(first.locale, Locale::Es);
            assert_eq!(repo.reads.load(Ordering::SeqCst), 1);

            let second = svc.get_or_default(gid).await?;
            assert_eq!(second, first);
            assert_eq!(repo.reads.load(Ordering::SeqCst), 1);

            svc.invalidate(gid).await;
            let _third = svc.get_or_default(gid).await?;
            assert_eq!(repo.reads.load(Ordering::SeqCst), 2);
            Ok::<_, AppError>(())
        })?;
        Ok(())
    }

    #[test]
    fn setup_authorization_and_validation_are_enforced_against_existing_policy()
    -> Result<(), Box<dyn std::error::Error>> {
        let repo = Arc::new(MockGuildConfigRepo::default());
        let caches = NebulosaCaches::new(16, 16);
        let svc = GuildConfigService::new(repo.clone(), caches);
        let gid = GuildId::new(888)?;

        let member = make_actor(1, false, false, false)?;
        let manager = make_actor(2, false, false, true)?;
        let admin = make_actor(3, false, true, false)?;

        block_on(async {
            // Plain member denied by default AdminOrManageServer policy.
            assert!(matches!(
                svc.authorize_view(&member, gid).await,
                Err(AppError::Domain(DomainError::PermissionDenied("setup")))
            ));

            // Manage Guild passes default AdminOrManageServer policy.
            let updated = svc
                .update_authorized(&manager, gid, |cfg| {
                    cfg.locale = Locale::Ja;
                    cfg.setup_policy = SetupPolicy::StrictAdminOnly;
                    Ok(())
                })
                .await?;
            assert_eq!(updated.locale, Locale::Ja);
            assert_eq!(svc.get_locale(gid).await?, Locale::Ja);
            assert_eq!(repo.writes.load(Ordering::SeqCst), 1);

            // Once StrictAdminOnly is active, Manage Guild cannot view OR downgrade policy!
            assert!(matches!(
                svc.authorize_view(&manager, gid).await,
                Err(AppError::Domain(DomainError::PermissionDenied("setup")))
            ));
            let mut downgrade = updated.clone();
            downgrade.setup_policy = SetupPolicy::AdminOrManageServer;
            assert!(matches!(
                svc.save_authorized(&manager, downgrade).await,
                Err(AppError::Domain(DomainError::PermissionDenied("setup")))
            ));

            // Invalid config is rejected without writing to repo.
            let mut invalid = updated.clone();
            invalid.daily_base_coins = 0;
            assert!(matches!(
                svc.save_authorized(&admin, invalid).await,
                Err(AppError::Domain(DomainError::Validation(_)))
            ));
            assert_eq!(repo.writes.load(Ordering::SeqCst), 1);

            // Admin succeeds and refreshes cache.
            let saved = svc
                .update_authorized(&admin, gid, |cfg| {
                    cfg.welcome.enabled = true;
                    Ok(())
                })
                .await?;
            assert!(saved.welcome.enabled);
            assert_eq!(repo.writes.load(Ordering::SeqCst), 2);
            Ok::<_, AppError>(())
        })?;
        Ok(())
    }

    #[test]
    fn warn_thresholds_update_validates_ordering_and_clears_optional_thresholds()
    -> Result<(), Box<dyn std::error::Error>> {
        let repo = Arc::new(MockGuildConfigRepo::default());
        let caches = NebulosaCaches::new(16, 16);
        let svc = GuildConfigService::new(repo.clone(), caches);
        let gid = GuildId::new(901)?;
        let admin = make_actor(10, false, true, false)?;
        let manager = make_actor(11, false, false, true)?;

        block_on(async {
            let updated = svc
                .update_warn_thresholds(
                    &admin,
                    gid,
                    Some(Some(2)),
                    Some(1_800),
                    Some(Some(4)),
                    Some(Some(6)),
                )
                .await?;
            assert_eq!(updated.warn_thresholds.mute_at, Some(2));
            assert_eq!(updated.warn_thresholds.mute_duration_secs, 1_800);
            assert_eq!(updated.warn_thresholds.kick_at, Some(4));
            assert_eq!(updated.warn_thresholds.ban_at, Some(6));

            // Clear optional thresholds via Some(None).
            let cleared = svc
                .update_warn_thresholds(&admin, gid, Some(None), None, None, Some(None))
                .await?;
            assert_eq!(cleared.warn_thresholds.mute_at, None);
            assert_eq!(cleared.warn_thresholds.kick_at, Some(4));
            assert_eq!(cleared.warn_thresholds.ban_at, None);

            // Invalid ordering (ban_at <= kick_at) and zero duration are rejected.
            assert!(matches!(
                svc.update_warn_thresholds(&admin, gid, None, None, None, Some(Some(4)))
                    .await,
                Err(AppError::Domain(DomainError::Validation(_)))
            ));
            assert!(matches!(
                svc.update_warn_thresholds(&admin, gid, None, Some(0), None, None)
                    .await,
                Err(AppError::Domain(DomainError::Validation(_)))
            ));
            assert_eq!(repo.writes.load(Ordering::SeqCst), 2);

            // StrictAdminOnly rejects ManageGuild.
            svc.update_authorized(&admin, gid, |cfg| {
                cfg.setup_policy = SetupPolicy::StrictAdminOnly;
                Ok(())
            })
            .await?;
            assert!(matches!(
                svc.update_warn_thresholds(&manager, gid, Some(Some(3)), None, None, None)
                    .await,
                Err(AppError::Domain(DomainError::PermissionDenied("setup")))
            ));
            Ok::<_, AppError>(())
        })?;
        Ok(())
    }

    #[test]
    fn permission_roles_add_dedup_remove_and_clear_work() -> Result<(), Box<dyn std::error::Error>>
    {
        let repo = Arc::new(MockGuildConfigRepo::default());
        let caches = NebulosaCaches::new(16, 16);
        let svc = GuildConfigService::new(repo, caches);
        let gid = GuildId::new(902)?;
        let admin = make_actor(10, false, true, false)?;
        let r1 = RoleId::new(501)?;
        let r2 = RoleId::new(502)?;

        block_on(async {
            // Missing role_id on add/remove fails.
            assert!(matches!(
                svc.set_permission_role(
                    &admin,
                    gid,
                    PermissionKey::EconomyManage,
                    None,
                    false,
                    false
                )
                .await,
                Err(AppError::Domain(DomainError::Validation(_)))
            ));

            svc.set_permission_role(
                &admin,
                gid,
                PermissionKey::EconomyManage,
                Some(r1),
                false,
                false,
            )
            .await?;
            svc.set_permission_role(
                &admin,
                gid,
                PermissionKey::EconomyManage,
                Some(r1),
                false,
                false,
            )
            .await?;
            let cfg = svc
                .set_permission_role(
                    &admin,
                    gid,
                    PermissionKey::EconomyManage,
                    Some(r2),
                    false,
                    false,
                )
                .await?;
            assert_eq!(
                cfg.permission_roles.get(&PermissionKey::EconomyManage),
                Some(&vec![r1, r2])
            );

            let cfg = svc
                .set_permission_role(
                    &admin,
                    gid,
                    PermissionKey::EconomyManage,
                    Some(r1),
                    true,
                    false,
                )
                .await?;
            assert_eq!(
                cfg.permission_roles.get(&PermissionKey::EconomyManage),
                Some(&vec![r2])
            );

            // Removing last role prunes empty key.
            let cfg = svc
                .set_permission_role(
                    &admin,
                    gid,
                    PermissionKey::EconomyManage,
                    Some(r2),
                    true,
                    false,
                )
                .await?;
            assert!(
                !cfg.permission_roles
                    .contains_key(&PermissionKey::EconomyManage)
            );

            // Clear all removes populated list cleanly.
            svc.set_permission_role(
                &admin,
                gid,
                PermissionKey::TicketsManage,
                Some(r1),
                false,
                false,
            )
            .await?;
            let cfg = svc
                .set_permission_role(&admin, gid, PermissionKey::TicketsManage, None, false, true)
                .await?;
            assert!(
                !cfg.permission_roles
                    .contains_key(&PermissionKey::TicketsManage)
            );
            Ok::<_, AppError>(())
        })?;
        Ok(())
    }

    #[test]
    fn xp_config_updates_channels_tiers_and_rejects_zero_values()
    -> Result<(), Box<dyn std::error::Error>> {
        let repo = Arc::new(MockGuildConfigRepo::default());
        let caches = NebulosaCaches::new(16, 16);
        let svc = GuildConfigService::new(repo, caches);
        let gid = GuildId::new(903)?;
        let admin = make_actor(10, false, true, false)?;
        let ch1 = ChannelId::new(701)?;
        let ch2 = ChannelId::new(702)?;
        let r5 = RoleId::new(805)?;
        let r10 = RoleId::new(810)?;

        block_on(async {
            // Insert level 10 first, then level 5 -> sorted [5, 10].
            svc.update_xp_config(
                &admin,
                gid,
                UpdateXpConfigInput {
                    enabled: Some(false),
                    xp_per_message: Some(20),
                    cooldown_secs: Some(30),
                    min_chars: Some(4),
                    base_xp: Some(150),
                    notify_channel: Some(Some(ch1)),
                    ignore_channel: Some((ch2, true)),
                    clear_ignored_channels: false,
                    level_role_mode: Some(LevelRoleMode::Cumulative),
                    level_role: Some((10, r10, true)),
                },
            )
            .await?;

            let cfg = svc
                .update_xp_config(
                    &admin,
                    gid,
                    UpdateXpConfigInput {
                        level_role: Some((5, r5, true)),
                        notify_channel: Some(None),
                        ..UpdateXpConfigInput::default()
                    },
                )
                .await?;
            assert!(!cfg.xp.enabled);
            assert_eq!(cfg.xp.xp_per_message, 20);
            assert_eq!(cfg.xp.cooldown_secs, 30);
            assert_eq!(cfg.xp.min_chars, 4);
            assert_eq!(cfg.xp.base_xp, 150);
            assert_eq!(cfg.xp.notify_channel_id, None);
            assert!(cfg.xp.ignored_channels.contains(&ch2));
            assert_eq!(cfg.xp.level_role_mode, LevelRoleMode::Cumulative);
            assert_eq!(
                cfg.xp.level_roles,
                vec![
                    LevelRoleTier {
                        level: 5,
                        role_id: r5,
                    },
                    LevelRoleTier {
                        level: 10,
                        role_id: r10,
                    },
                ]
            );

            assert!(matches!(
                svc.update_xp_config(
                    &admin,
                    gid,
                    UpdateXpConfigInput {
                        xp_per_message: Some(0),
                        ..UpdateXpConfigInput::default()
                    }
                )
                .await,
                Err(AppError::Domain(DomainError::Validation(_)))
            ));
            assert!(matches!(
                svc.update_xp_config(
                    &admin,
                    gid,
                    UpdateXpConfigInput {
                        level_role: Some((0, r5, true)),
                        ..UpdateXpConfigInput::default()
                    }
                )
                .await,
                Err(AppError::Domain(DomainError::Validation(_)))
            ));
            Ok::<_, AppError>(())
        })?;
        Ok(())
    }

    #[test]
    fn ticket_settings_and_daily_coins_enforce_invariants() -> Result<(), Box<dyn std::error::Error>>
    {
        let repo = Arc::new(MockGuildConfigRepo::default());
        let caches = NebulosaCaches::new(16, 16);
        let svc = GuildConfigService::new(repo, caches);
        let gid = GuildId::new(904)?;
        let admin = make_actor(10, false, true, false)?;

        block_on(async {
            let cfg = svc
                .update_ticket_settings(&admin, gid, Some(12), Some(24), Some(60), Some(500))
                .await?;
            assert_eq!(cfg.tickets.warn_inactive_secs, 12 * 3_600);
            assert_eq!(cfg.tickets.close_inactive_secs, 24 * 3_600);
            assert_eq!(cfg.tickets.retention_days, 60);
            assert_eq!(cfg.daily_base_coins, 500);

            assert!(matches!(
                svc.update_ticket_settings(&admin, gid, Some(48), Some(24), None, None)
                    .await,
                Err(AppError::Domain(DomainError::Validation(_)))
            ));
            assert!(matches!(
                svc.update_ticket_settings(&admin, gid, None, None, Some(0), None)
                    .await,
                Err(AppError::Domain(DomainError::Validation(_)))
            ));
            assert!(matches!(
                svc.update_ticket_settings(&admin, gid, None, None, None, Some(0))
                    .await,
                Err(AppError::Domain(DomainError::Validation(_)))
            ));
            Ok::<_, AppError>(())
        })?;
        Ok(())
    }

    #[tokio::test]
    async fn concurrent_updates_serialize_per_guild_without_lost_updates()
    -> Result<(), Box<dyn std::error::Error>> {
        let repo = Arc::new(MockGuildConfigRepo::default());
        let caches = NebulosaCaches::new(16, 16);
        let svc = GuildConfigService::new(repo, caches);
        let gid = GuildId::new(905)?;
        let admin = make_actor(10, false, true, false)?;

        let svc_a = svc.clone();
        let svc_b = svc.clone();
        let admin_a = admin.clone();
        let admin_b = admin.clone();

        let (res_a, res_b) = tokio::join!(
            svc_a.update_authorized(&admin_a, gid, |cfg| {
                cfg.welcome.enabled = true;
                Ok(())
            }),
            svc_b.update_authorized(&admin_b, gid, |cfg| {
                cfg.goodbye.enabled = true;
                Ok(())
            }),
        );
        res_a?;
        res_b?;

        let final_cfg = svc.get_or_default(gid).await?;
        assert!(final_cfg.welcome.enabled);
        assert!(final_cfg.goodbye.enabled);
        Ok(())
    }
}
