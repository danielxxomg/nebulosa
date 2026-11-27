//! Guild configuration use-case service with L1 cache read-through and RBAC enforcement.

use std::sync::Arc;

use nebulosa_domain::{
    ActorAuthority, DomainError, GuildConfig, GuildId, Locale, PermissionKey, authorize_permission,
    authorize_setup,
};

use crate::{AppError, GuildConfigRepo, NebulosaCaches};

/// Application service managing guild configuration persistence, L1 caching,
/// and domain [`authorize_setup`] enforcement.
#[derive(Clone)]
pub struct GuildConfigService {
    repo: Arc<dyn GuildConfigRepo>,
    caches: NebulosaCaches,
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
        Self { repo, caches }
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
        let existing = self.get_or_default(config.guild_id).await?;
        authorize_setup(actor, existing.setup_policy)?;
        config.validate()?;
        self.repo.upsert_guild_config(&config).await?;
        self.caches.invalidate_guild_config(config.guild_id).await;
        self.caches.insert_guild_config(config.clone()).await;
        Ok(config)
    }

    /// Atomically loads, authorizes, mutates, validates, persists, and refreshes
    /// L1 cache for `guild_id`.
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
        let mut config = self.get_or_default(guild_id).await?;
        authorize_setup(actor, config.setup_policy)?;
        mutate(&mut config)?;
        self.commit_update(config).await
    }

    /// Atomically loads, authorizes against `key` ([`authorize_permission`]), mutates,
    /// validates, persists, and refreshes L1 cache for `guild_id`.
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

    /// Invalidates any L1 cached configuration for `guild_id`.
    pub async fn invalidate(&self, guild_id: GuildId) {
        self.caches.invalidate_guild_config(guild_id).await;
    }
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
}
