//! Bounded L1 `moka` caches for guild configs and paginated leaderboards.

use std::sync::Arc;
use std::time::Duration;

use moka::future::Cache;
use nebulosa_domain::{GuildConfig, GuildId, LeaderboardEntry, LeaderboardKey, LeaderboardSort};

/// L1 in-memory caches scoped by guild and query dimensions.
#[derive(Debug, Clone)]
pub struct NebulosaCaches {
    /// Guild configuration cache (`GuildId` -> `Arc<GuildConfig>`).
    pub guild_config: Cache<GuildId, Arc<GuildConfig>>,
    /// Paginated leaderboard cache (`(GuildId, LeaderboardSort, page)` -> `Arc<Vec<LeaderboardEntry>>`).
    pub leaderboard: Cache<(GuildId, LeaderboardSort, u32), Arc<Vec<LeaderboardEntry>>>,
    /// Companion exact `has_next` pagination flag cached alongside leaderboard pages.
    leaderboard_has_next: Cache<(GuildId, LeaderboardSort, u32), bool>,
}

impl Default for NebulosaCaches {
    fn default() -> Self {
        Self::new(1_024, 4_096)
    }
}

impl NebulosaCaches {
    /// Creates bounded L1 caches for guild configs (`300s` TTL) and leaderboards (`30s` TTL).
    #[must_use]
    pub fn new(max_guilds: u64, max_leaderboard_pages: u64) -> Self {
        let guild_config = Cache::builder()
            .max_capacity(max_guilds)
            .time_to_live(Duration::from_mins(5))
            .build();

        let leaderboard = Cache::builder()
            .max_capacity(max_leaderboard_pages)
            .time_to_live(Duration::from_secs(30))
            .support_invalidation_closures()
            .build();

        let leaderboard_has_next = Cache::builder()
            .max_capacity(max_leaderboard_pages)
            .time_to_live(Duration::from_secs(30))
            .support_invalidation_closures()
            .build();

        Self {
            guild_config,
            leaderboard,
            leaderboard_has_next,
        }
    }

    /// Looks up a cached [`GuildConfig`].
    pub async fn get_guild_config(&self, guild_id: GuildId) -> Option<Arc<GuildConfig>> {
        self.guild_config.get(&guild_id).await
    }

    /// Inserts or refreshes a cached [`GuildConfig`].
    pub async fn insert_guild_config(&self, config: GuildConfig) {
        self.guild_config
            .insert(config.guild_id, Arc::new(config))
            .await;
    }

    /// Invalidates a single guild's cached configuration.
    pub async fn invalidate_guild_config(&self, guild_id: GuildId) {
        self.guild_config.invalidate(&guild_id).await;
    }

    /// Looks up a cached leaderboard page isolated by `(guild_id, sort, page)`.
    pub async fn get_leaderboard(&self, key: LeaderboardKey) -> Option<Arc<Vec<LeaderboardEntry>>> {
        self.leaderboard
            .get(&(key.guild_id, key.sort, key.page))
            .await
    }

    /// Inserts a leaderboard page under `(key.guild_id, key.sort, key.page)`.
    pub async fn insert_leaderboard(&self, key: LeaderboardKey, entries: Vec<LeaderboardEntry>) {
        let cache_key = (key.guild_id, key.sort, key.page);
        self.leaderboard.insert(cache_key, Arc::new(entries)).await;
        self.leaderboard_has_next.invalidate(&cache_key).await;
    }

    /// Looks up a cached leaderboard page together with its exact `has_next` pagination flag.
    pub async fn get_leaderboard_page(
        &self,
        key: LeaderboardKey,
    ) -> Option<(Arc<Vec<LeaderboardEntry>>, bool)> {
        let cache_key = (key.guild_id, key.sort, key.page);
        let entries = self.leaderboard.get(&cache_key).await?;
        let has_next = self.leaderboard_has_next.get(&cache_key).await?;
        Some((entries, has_next))
    }

    /// Inserts a leaderboard page and its exact `has_next` pagination flag atomically into L1 cache.
    pub async fn insert_leaderboard_page(
        &self,
        key: LeaderboardKey,
        entries: Vec<LeaderboardEntry>,
        has_next: bool,
    ) {
        let cache_key = (key.guild_id, key.sort, key.page);
        self.leaderboard.insert(cache_key, Arc::new(entries)).await;
        self.leaderboard_has_next.insert(cache_key, has_next).await;
    }

    /// Invalidates all cached leaderboard pages and sort modes belonging to `guild_id`.
    pub async fn invalidate_guild_leaderboard(&self, guild_id: GuildId) {
        if let Err(err) = self
            .leaderboard
            .invalidate_entries_if(move |(gid, _, _), _| *gid == guild_id)
        {
            tracing::error!(?err, %guild_id, "failed to invalidate guild leaderboard cache");
        }
        if let Err(err) = self
            .leaderboard_has_next
            .invalidate_entries_if(move |(gid, _, _), _| *gid == guild_id)
        {
            tracing::error!(?err, %guild_id, "failed to invalidate guild leaderboard has_next cache");
        }
        self.leaderboard.run_pending_tasks().await;
        self.leaderboard_has_next.run_pending_tasks().await;
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use nebulosa_domain::{DomainError, Locale, UserId};

    use super::*;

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

    #[test]
    fn leaderboard_cache_isolates_pages_and_invalidates_by_guild() -> Result<(), DomainError> {
        let caches = NebulosaCaches::new(16, 32);
        let g1 = GuildId::new(1)?;
        let g2 = GuildId::new(2)?;
        let k1_xp_p1 = LeaderboardKey::new(g1, LeaderboardSort::Xp, 1)?;
        let k1_xp_p2 = LeaderboardKey::new(g1, LeaderboardSort::Xp, 2)?;
        let k1_coins_p1 = LeaderboardKey::new(g1, LeaderboardSort::Coins, 1)?;
        let k2_xp_p1 = LeaderboardKey::new(g2, LeaderboardSort::Xp, 1)?;

        let e1 = vec![LeaderboardEntry {
            user_id: UserId::new(10)?,
            score: 100,
            level: 2,
            updated_at_epoch_ms: 1,
            rank: Some(1),
        }];
        let e2 = vec![LeaderboardEntry {
            user_id: UserId::new(20)?,
            score: 50,
            level: 1,
            updated_at_epoch_ms: 2,
            rank: Some(11),
        }];

        block_on(async {
            caches.insert_leaderboard(k1_xp_p1, e1.clone()).await;
            caches.insert_leaderboard(k1_xp_p2, e2.clone()).await;
            caches.insert_leaderboard(k1_coins_p1, e2).await;
            caches.insert_leaderboard(k2_xp_p1, e1).await;

            assert_eq!(
                caches.get_leaderboard(k1_xp_p1).await.map(|v| v[0].user_id),
                Some(UserId::new(10)?)
            );
            assert_eq!(
                caches.get_leaderboard(k1_xp_p2).await.map(|v| v[0].user_id),
                Some(UserId::new(20)?)
            );
            assert_eq!(
                caches
                    .get_leaderboard(k1_coins_p1)
                    .await
                    .map(|v| v[0].user_id),
                Some(UserId::new(20)?)
            );

            caches.invalidate_guild_leaderboard(g1).await;
            assert!(caches.get_leaderboard(k1_xp_p1).await.is_none());
            assert!(caches.get_leaderboard(k1_xp_p2).await.is_none());
            assert!(caches.get_leaderboard(k1_coins_p1).await.is_none());
            assert!(caches.get_leaderboard(k2_xp_p1).await.is_some());

            let mut cfg = GuildConfig::new(g1);
            cfg.locale = Locale::Ja;
            caches.insert_guild_config(cfg).await;
            assert_eq!(
                caches.get_guild_config(g1).await.map(|c| c.locale),
                Some(Locale::Ja)
            );
            caches.invalidate_guild_config(g1).await;
            assert!(caches.get_guild_config(g1).await.is_none());
            Ok::<_, DomainError>(())
        })
    }
}
