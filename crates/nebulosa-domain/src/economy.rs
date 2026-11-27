//! Economy, daily streak grace window, deterministic leaderboard ranking, and `/banana` RNG.

use std::cmp::Ordering;

use crate::{DomainError, GuildId, UserId};

/// Standard 24-hour cooldown between `/daily` claims.
pub const DAILY_COOLDOWN_MS: i64 = 24 * 3_600 * 1_000;
/// Rolling 48-hour grace window from the last claim before resetting streak.
pub const DAILY_GRACE_WINDOW_MS: i64 = 48 * 3_600 * 1_000;
/// Maximum number of additional streak days contributing `+10%/day` bonus.
pub const MAX_STREAK_BONUS_DAYS: u32 = 7;

/// Guild-scoped economy and XP progression state for a member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberEconomy {
    /// Owning guild ID.
    pub guild_id: GuildId,
    /// Member user ID.
    pub user_id: UserId,
    /// Coin balance.
    pub coins: u64,
    /// Total XP accumulated.
    pub xp: u64,
    /// Current level.
    pub level: u32,
    /// Current daily claim streak count.
    pub daily_streak: u32,
    /// Timestamp of last successful `/daily` claim (UTC epoch ms).
    pub last_daily_claim_epoch_ms: Option<i64>,
    /// Timestamp of last awarded message XP (UTC epoch ms).
    pub last_xp_epoch_ms: Option<i64>,
    /// Last balance/XP mutation timestamp for deterministic tie-breaks.
    pub updated_at_epoch_ms: i64,
}

/// Result of attempting a `/daily` claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DailyClaimResult {
    /// Claim succeeded and awarded `coins_awarded`.
    Claimed {
        /// Coins added to the member's balance.
        coins_awarded: u64,
        /// Updated balance after the claim.
        new_balance: u64,
        /// Updated daily streak count.
        streak: u32,
        /// Bonus percentage applied (`0..=70`).
        bonus_percent: u32,
        /// Whether an existing streak expired beyond the 48h rolling grace window.
        streak_reset: bool,
    },
    /// Claim is still on its 24h cooldown.
    Cooldown {
        /// Remaining wait duration in milliseconds.
        retry_after_ms: i64,
        /// UTC epoch milliseconds when the next claim becomes eligible.
        next_claim_at_epoch_ms: i64,
    },
}

impl MemberEconomy {
    /// Creates an empty economy profile for `(guild_id, user_id)`.
    #[must_use]
    pub const fn new(guild_id: GuildId, user_id: UserId, now_ms: i64) -> Self {
        Self {
            guild_id,
            user_id,
            coins: 0,
            xp: 0,
            level: 0,
            daily_streak: 0,
            last_daily_claim_epoch_ms: None,
            last_xp_epoch_ms: None,
            updated_at_epoch_ms: now_ms,
        }
    }

    /// Processes a `/daily` claim using a rolling 48h grace window from `last_daily_claim_epoch_ms`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::Validation`] if `now_ms` precedes the previously recorded claim timestamp.
    pub fn claim_daily(
        &mut self,
        now_ms: i64,
        base_coins: u64,
    ) -> Result<DailyClaimResult, DomainError> {
        let (new_streak, streak_reset) = match self.last_daily_claim_epoch_ms {
            Some(last_ms) => {
                if now_ms < last_ms {
                    return Err(DomainError::Validation(
                        "daily claim timestamp precedes previous claim".to_owned(),
                    ));
                }
                let elapsed = now_ms - last_ms;
                if elapsed < DAILY_COOLDOWN_MS {
                    return Ok(DailyClaimResult::Cooldown {
                        retry_after_ms: DAILY_COOLDOWN_MS - elapsed,
                        next_claim_at_epoch_ms: last_ms.saturating_add(DAILY_COOLDOWN_MS),
                    });
                }
                if elapsed <= DAILY_GRACE_WINDOW_MS {
                    (self.daily_streak.saturating_add(1), false)
                } else {
                    (1, self.daily_streak > 0)
                }
            }
            None => (1, false),
        };

        let bonus_days = new_streak.saturating_sub(1).min(MAX_STREAK_BONUS_DAYS);
        let bonus_percent = bonus_days * 10;
        let bonus_coins = base_coins.saturating_mul(u64::from(bonus_percent)) / 100;
        let coins_awarded = base_coins.saturating_add(bonus_coins);

        self.coins = self.coins.saturating_add(coins_awarded);
        self.daily_streak = new_streak;
        self.last_daily_claim_epoch_ms = Some(now_ms);
        self.updated_at_epoch_ms = now_ms;

        Ok(DailyClaimResult::Claimed {
            coins_awarded,
            new_balance: self.coins,
            streak: new_streak,
            bonus_percent,
            streak_reset,
        })
    }

    /// Adds `xp_gain` to this member, updates `level` using `base_xp`, records `now_ms`,
    /// and returns `Some(new_level)` whenever one or more levels were gained.
    pub fn award_xp(&mut self, xp_gain: u64, base_xp: u64, now_ms: i64) -> Option<u32> {
        let previous_level = self.level;
        self.xp = self.xp.saturating_add(xp_gain);
        self.last_xp_epoch_ms = Some(now_ms);
        self.updated_at_epoch_ms = now_ms;
        let next_level = evaluate_level_from_xp(self.xp, base_xp).max(previous_level);
        self.level = next_level;
        (next_level > previous_level).then_some(next_level)
    }
}

/// Cumulative XP required to reach `level` under triangular scaling (`base_xp * L * (L + 1) / 2`).
#[must_use]
pub fn xp_required_for_level(level: u32, base_xp: u64) -> u64 {
    let base = base_xp.max(1);
    let lvl = u64::from(level);
    let next = lvl.saturating_add(1);
    base.saturating_mul(lvl.saturating_mul(next) / 2)
}

/// Computes the highest level unlocked at cumulative `xp` (`level 1` starts at `base_xp`).
#[must_use]
pub fn evaluate_level_from_xp(xp: u64, base_xp: u64) -> u32 {
    let base = base_xp.max(1);
    let mut level = 0_u32;
    while let Some(next) = level.checked_add(1) {
        if xp < xp_required_for_level(next, base) {
            break;
        }
        level = next;
        if level >= 10_000 {
            break;
        }
    }
    level
}

/// Computes level progress percentage in `[0.0, 100.0]` for Rank cards.
#[must_use]
#[expect(clippy::cast_precision_loss)]
pub fn xp_progress_percent(level: u32, xp: u64, base_xp: u64) -> f32 {
    if xp == 0 {
        return 8.0;
    }
    let floor = xp_required_for_level(level, base_xp);
    let ceil = xp_required_for_level(level.saturating_add(1), base_xp);
    let span = ceil.saturating_sub(floor).max(1);
    let gained = xp.saturating_sub(floor).min(span);
    ((gained as f32 / span as f32) * 100.0).clamp(10.0, 100.0)
}

/// Metric used to sort a guild leaderboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LeaderboardSort {
    /// Rank by accumulated XP.
    Xp,
    /// Rank by coin balance.
    Coins,
}

/// Paginated cache key isolating guild, sort metric, and 1-based page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LeaderboardKey {
    /// Guild scope.
    pub guild_id: GuildId,
    /// Sort dimension.
    pub sort: LeaderboardSort,
    /// 1-based page number.
    pub page: u32,
}

impl LeaderboardKey {
    /// Creates a validated [`LeaderboardKey`] requiring `page >= 1`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::Validation`] when `page == 0`.
    pub fn new(guild_id: GuildId, sort: LeaderboardSort, page: u32) -> Result<Self, DomainError> {
        if page == 0 {
            return Err(DomainError::Validation(
                "leaderboard page must be >= 1".to_owned(),
            ));
        }
        Ok(Self {
            guild_id,
            sort,
            page,
        })
    }
}

/// Single entry rendered on a guild leaderboard page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaderboardEntry {
    /// Member user ID.
    pub user_id: UserId,
    /// Metric score (`xp` or `coins`).
    pub score: u64,
    /// Member level.
    pub level: u32,
    /// Last updated timestamp used for deterministic tie-breaks (`ASC`).
    pub updated_at_epoch_ms: i64,
    /// Computed 1-based rank (`None` when unranked at `0` score).
    pub rank: Option<u32>,
}

/// Deterministic comparator: `score DESC`, `updated_at_epoch_ms ASC`, `user_id ASC`.
#[must_use]
pub fn compare_leaderboard_entries(a: &LeaderboardEntry, b: &LeaderboardEntry) -> Ordering {
    b.score
        .cmp(&a.score)
        .then_with(|| a.updated_at_epoch_ms.cmp(&b.updated_at_epoch_ms))
        .then_with(|| a.user_id.cmp(&b.user_id))
}

/// Sorts `entries` deterministically and assigns 1-based ranks (`score == 0` stays `None`).
pub fn sort_leaderboard(entries: &mut [LeaderboardEntry]) {
    entries.sort_by(compare_leaderboard_entries);
    for (idx, entry) in entries.iter_mut().enumerate() {
        entry.rank = if entry.score == 0 {
            None
        } else {
            u32::try_from(idx.saturating_add(1)).ok()
        };
    }
}

/// Computes the deterministic 1-based rank of `target_user_id` within `entries`,
/// returning `None` when the target is absent or has a `0` score.
#[must_use]
pub fn compute_rank(entries: &[LeaderboardEntry], target_user_id: UserId) -> Option<u32> {
    let target = entries
        .iter()
        .find(|entry| entry.user_id == target_user_id)?;
    if target.score == 0 {
        return None;
    }
    let ahead = entries
        .iter()
        .filter(|entry| {
            entry.score > 0 && compare_leaderboard_entries(entry, target) == Ordering::Less
        })
        .count();
    u32::try_from(ahead.saturating_add(1)).ok()
}

/// Visual banana variant returned by `/banana`, separating the 1% `Dorada` pool
/// strictly from the 99% normal pool (`Banana01`..`Banana05`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BananaVariant {
    /// Normal pool variant `01`.
    Banana01,
    /// Normal pool variant `02`.
    Banana02,
    /// Normal pool variant `03`.
    Banana03,
    /// Normal pool variant `04`.
    Banana04,
    /// Normal pool variant `05`.
    Banana05,
    /// Ultra-rare 1% golden cosmic banana (`dorada.webp`).
    Dorada,
}

impl BananaVariant {
    /// The five normal-pool variants (`99%` branch). `Dorada` is strictly excluded.
    pub const NORMAL_POOL: [Self; 5] = [
        Self::Banana01,
        Self::Banana02,
        Self::Banana03,
        Self::Banana04,
        Self::Banana05,
    ];

    /// Asset filename under `Nebulosa-Assets/assets/images/banana/`.
    #[must_use]
    pub const fn asset_filename(self) -> &'static str {
        match self {
            Self::Banana01 => "banana_01.webp",
            Self::Banana02 => "banana_02.webp",
            Self::Banana03 => "banana_03.webp",
            Self::Banana04 => "banana_04.webp",
            Self::Banana05 => "banana_05.webp",
            Self::Dorada => "dorada.webp",
        }
    }

    /// Returns `true` exclusively for the 1% [`BananaVariant::Dorada`] outcome.
    #[must_use]
    pub const fn is_dorada(self) -> bool {
        matches!(self, Self::Dorada)
    }
}

/// Rolled `/banana` outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BananaRoll {
    /// Selected visual variant.
    pub variant: BananaVariant,
    /// Rolled size in centimeters (`30` for `Dorada`, `5..=25` for normal).
    pub length_cm: u16,
}

impl BananaRoll {
    /// Rolls a [`BananaRoll`] from explicit uniform samples:
    /// - `rarity_pct` in `0..100` (`0` selects `Dorada` [1%], `1..100` selects `NORMAL_POOL` [99%])
    /// - `normal_index` selects among the 5 normal variants
    /// - `normal_length_sample` selects a normal length in `5..=25` cm
    #[must_use]
    pub const fn from_samples(
        rarity_pct: u8,
        normal_index: usize,
        normal_length_sample: u16,
    ) -> Self {
        if rarity_pct.is_multiple_of(100) {
            return Self {
                variant: BananaVariant::Dorada,
                length_cm: 30,
            };
        }
        let variant = BananaVariant::NORMAL_POOL[normal_index % BananaVariant::NORMAL_POOL.len()];
        let length_cm = 5 + (normal_length_sample % 21);
        Self { variant, length_cm }
    }

    /// Deterministically rolls a [`BananaRoll`] from a 64-bit seed.
    #[must_use]
    pub const fn from_seed(seed: u64) -> Self {
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;

        let rarity_pct = (z % 100) as u8;
        let normal_index = ((z >> 8) % 5) as usize;
        let length_sample = ((z >> 16) % 21) as u16;
        Self::from_samples(rarity_pct, normal_index, length_sample)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daily_claim_uses_rolling_48h_grace_window_across_utc_midnights() -> Result<(), DomainError> {
        let gid = GuildId::new(1)?;
        let uid = UserId::new(2)?;
        let mut econ = MemberEconomy::new(gid, uid, 0);

        let t0 = 1_700_000_000_000_i64;
        let first = econ.claim_daily(t0, 100)?;
        assert_eq!(
            first,
            DailyClaimResult::Claimed {
                coins_awarded: 100,
                new_balance: 100,
                streak: 1,
                bonus_percent: 0,
                streak_reset: false,
            }
        );

        let too_soon = econ.claim_daily(t0 + DAILY_COOLDOWN_MS - 1, 100)?;
        assert!(matches!(
            too_soon,
            DailyClaimResult::Cooldown {
                retry_after_ms: 1,
                ..
            }
        ));

        // 47h59m later still keeps streak even if two UTC midnights crossed.
        let t1 = t0 + DAILY_GRACE_WINDOW_MS - 60_000;
        let second = econ.claim_daily(t1, 100)?;
        assert_eq!(
            second,
            DailyClaimResult::Claimed {
                coins_awarded: 110,
                new_balance: 210,
                streak: 2,
                bonus_percent: 10,
                streak_reset: false,
            }
        );

        // Beyond 48h resets streak to 1.
        let t2 = t1 + DAILY_GRACE_WINDOW_MS + 1;
        let third = econ.claim_daily(t2, 100)?;
        assert_eq!(
            third,
            DailyClaimResult::Claimed {
                coins_awarded: 100,
                new_balance: 310,
                streak: 1,
                bonus_percent: 0,
                streak_reset: true,
            }
        );

        // Streak bonus caps at +70% (7 additional days).
        let mut capped_econ = MemberEconomy::new(gid, uid, 0);
        let mut now = t0;
        for _ in 0..10 {
            let _ = capped_econ.claim_daily(now, 100)?;
            now += DAILY_COOLDOWN_MS;
        }
        assert_eq!(capped_econ.daily_streak, 10);
        let eleventh = capped_econ.claim_daily(now, 100)?;
        assert!(matches!(
            eleventh,
            DailyClaimResult::Claimed {
                coins_awarded: 170,
                bonus_percent: 70,
                streak: 11,
                ..
            }
        ));
        Ok(())
    }

    #[test]
    fn leaderboard_tie_breaks_and_rank_match_and_zero_is_unranked() -> Result<(), DomainError> {
        let gid = GuildId::new(1)?;
        assert!(LeaderboardKey::new(gid, LeaderboardSort::Xp, 0).is_err());
        let key = LeaderboardKey::new(gid, LeaderboardSort::Xp, 1)?;
        assert_eq!(key.page, 1);

        let u_early = UserId::new(30)?;
        let u_late = UserId::new(10)?;
        let u_tie_low_id = UserId::new(5)?;
        let u_zero = UserId::new(99)?;

        let mut entries = vec![
            LeaderboardEntry {
                user_id: u_zero,
                score: 0,
                level: 0,
                updated_at_epoch_ms: 1,
                rank: None,
            },
            LeaderboardEntry {
                user_id: u_late,
                score: 500,
                level: 4,
                updated_at_epoch_ms: 200,
                rank: None,
            },
            LeaderboardEntry {
                user_id: u_early,
                score: 500,
                level: 4,
                updated_at_epoch_ms: 100,
                rank: None,
            },
            LeaderboardEntry {
                user_id: u_tie_low_id,
                score: 500,
                level: 4,
                updated_at_epoch_ms: 100,
                rank: None,
            },
        ];

        assert_eq!(compute_rank(&entries, u_tie_low_id), Some(1));
        assert_eq!(compute_rank(&entries, u_early), Some(2));
        assert_eq!(compute_rank(&entries, u_late), Some(3));
        assert_eq!(compute_rank(&entries, u_zero), None);

        sort_leaderboard(&mut entries);
        assert_eq!(entries[0].user_id, u_tie_low_id);
        assert_eq!(entries[0].rank, Some(1));
        assert_eq!(entries[1].user_id, u_early);
        assert_eq!(entries[1].rank, Some(2));
        assert_eq!(entries[2].user_id, u_late);
        assert_eq!(entries[2].rank, Some(3));
        assert_eq!(entries[3].user_id, u_zero);
        assert_eq!(entries[3].rank, None);
        Ok(())
    }

    #[test]
    fn banana_pool_strictly_isolates_dorada_to_one_percent() {
        let dorada = BananaRoll::from_samples(0, 3, 12);
        assert_eq!(dorada.variant, BananaVariant::Dorada);
        assert_eq!(dorada.length_cm, 30);
        assert!(dorada.variant.is_dorada());
        assert_eq!(dorada.variant.asset_filename(), "dorada.webp");

        for pct in 1_u8..100 {
            for idx in 0..10 {
                let roll = BananaRoll::from_samples(pct, idx, 10);
                assert!(!roll.variant.is_dorada());
                assert_ne!(roll.variant, BananaVariant::Dorada);
                assert!((5..=25).contains(&roll.length_cm));
            }
        }

        let seeded = BananaRoll::from_seed(42);
        assert!((5..=30).contains(&seeded.length_cm));
    }

    #[test]
    fn xp_curve_and_level_up_progression_stay_consistent() -> Result<(), DomainError> {
        let mut econ = MemberEconomy::new(GuildId::new(1)?, UserId::new(2)?, 0);
        assert_eq!(xp_required_for_level(0, 100), 0);
        assert_eq!(xp_required_for_level(1, 100), 100);
        assert_eq!(xp_required_for_level(2, 100), 300);
        assert_eq!(xp_required_for_level(3, 100), 600);
        assert_eq!(evaluate_level_from_xp(99, 100), 0);
        assert_eq!(evaluate_level_from_xp(100, 100), 1);
        assert_eq!(evaluate_level_from_xp(299, 100), 1);
        assert_eq!(evaluate_level_from_xp(300, 100), 2);

        assert_eq!(econ.award_xp(50, 100, 1_000), None);
        assert_eq!(econ.level, 0);
        assert_eq!(econ.award_xp(50, 100, 2_000), Some(1));
        assert_eq!(econ.level, 1);
        assert_eq!(econ.last_xp_epoch_ms, Some(2_000));
        assert_eq!(econ.award_xp(500, 100, 3_000), Some(3));
        assert_eq!(econ.level, 3);
        let pct = xp_progress_percent(3, 600, 100);
        assert!((10.0..=100.0).contains(&pct));
        Ok(())
    }
}
