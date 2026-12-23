//! Economy, XP anti-spam leveling, deterministic ranking, and `/banana` RNG service (Phase 7).

use std::collections::BTreeSet;
use std::collections::hash_map::RandomState;
use std::fmt;
use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use nebulosa_domain::{
    BananaRoll, ChannelId, DailyClaimResult, DomainError, GuildId, LeaderboardEntry,
    LeaderboardKey, LeaderboardSort, Locale, MemberEconomy, RoleId, UserId, compute_rank,
    xp_progress_percent,
};

use crate::{
    AppError, AuditLogEntry, AuditLogRepo, CardKind, CardRenderPort, CardRenderRequest, ClockPort,
    DiscordGatewayPort, EconomyRepo, FluentArgs, GuildConfigService, NebulosaCaches, RenderedCard,
    SystemClock, Translator,
};

/// Number of leaderboard entries displayed per 1-based page.
pub const LEADERBOARD_PAGE_SIZE: usize = 10;

/// Maximum number of dice allowed per `/fun dice` invocation.
pub const MAX_DICE_COUNT: u32 = 25;

/// Maximum number of sides allowed per die in `/fun dice`.
pub const MAX_DICE_SIDES: u32 = 10_000;

/// Maximum character length permitted for `/fun 8ball` questions.
pub const MAX_8BALL_QUESTION_CHARS: usize = 300;

/// Outcome returned by [`EconomyService::claim_daily`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailyClaimOutcome {
    /// Active guild locale used for localized formatting.
    pub locale: Locale,
    /// Domain claim result (`Claimed` or `Cooldown`).
    pub result: DailyClaimResult,
    /// Persisted (or unchanged, on cooldown) member economy profile.
    pub member: MemberEconomy,
}

/// Balance and streak snapshot returned by [`EconomyService::get_balance`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BalanceProfile {
    /// Active guild locale.
    pub locale: Locale,
    /// Current coin balance.
    pub coins: u64,
    /// Total accumulated XP.
    pub xp: u64,
    /// Current XP level.
    pub level: u32,
    /// Current daily streak count.
    pub daily_streak: u32,
    /// Timestamp of last `/daily` claim, if any.
    pub last_daily_claim_epoch_ms: Option<i64>,
}

/// One 1-based page of deterministically ranked leaderboard entries.
#[derive(Debug, Clone, PartialEq)]
pub struct LeaderboardPage {
    /// Guild scope.
    pub guild_id: GuildId,
    /// Active guild locale.
    pub locale: Locale,
    /// Sort dimension (`Xp` or `Coins`).
    pub sort: LeaderboardSort,
    /// 1-based page number.
    pub page: u32,
    /// Entries on this page (at most [`LEADERBOARD_PAGE_SIZE`]).
    pub entries: Vec<LeaderboardEntry>,
    /// Whether this page was served from [`NebulosaCaches`].
    pub cache_hit: bool,
    /// Whether another page may follow after this one.
    pub has_next: bool,
}

/// Member rank profile and optional rendered `CardKind::Rank` visual asset.
#[derive(Debug, Clone, PartialEq)]
pub struct RankProfile {
    /// Guild scope.
    pub guild_id: GuildId,
    /// Target user ID.
    pub user_id: UserId,
    /// Target display name sanitized for card/V2 rendering.
    pub display_name: String,
    /// Active guild locale.
    pub locale: Locale,
    /// Coin balance.
    pub coins: u64,
    /// Total XP.
    pub xp: u64,
    /// Current level.
    pub level: u32,
    /// 1-based deterministic rank (`None` when `xp == 0`).
    pub rank: Option<u32>,
    /// Progress percentage toward the next level (`8.0..=100.0`).
    pub progress_percent: f32,
    /// Rendered visual card (`AnimatedWebp` or `Png`), if rendering succeeded.
    pub rendered_card: Option<RenderedCard>,
    /// `true` when rendering failed or no renderer was attached, requiring V2 text fallback.
    pub render_fallback: bool,
}

/// Reason a message was skipped by [`EconomyService::award_message_xp`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XpIgnoreReason {
    /// Message author is a bot account.
    Bot,
    /// Guild XP progression is disabled.
    Disabled,
    /// Channel is listed in `XpConfig::ignored_channels`.
    IgnoredChannel,
    /// Trimmed content length is below `XpConfig::min_chars`.
    TooShort,
    /// Member is still within `XpConfig::cooldown_secs`.
    Cooldown,
}

/// Outcome returned by [`EconomyService::award_message_xp`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageXpOutcome {
    /// Message did not qualify for XP under [`nebulosa_domain::XpConfig`].
    Ignored {
        /// Exact anti-spam or configuration reason.
        reason: XpIgnoreReason,
    },
    /// Message awarded XP and persisted updated member state.
    Awarded {
        /// Active guild locale.
        locale: Locale,
        /// XP added to the member profile.
        xp_gained: u64,
        /// Updated member economy state.
        member: MemberEconomy,
        /// `Some(new_level)` when one or more levels were gained.
        leveled_up: Option<u32>,
        /// Configured tier roles added on level-up.
        added_roles: Vec<RoleId>,
        /// Configured tier roles removed on level-up (for example `HighestOnly` replacement).
        removed_roles: Vec<RoleId>,
        /// Channel where the `economy-level-up` announcement was sent, if dispatched.
        announced_channel_id: Option<ChannelId>,
        /// Non-fatal gateway error if role sync or announcement failed.
        gateway_error: Option<String>,
    },
}

/// Application service managing `/economy` commands, XP leveling, and leaderboard caching.
#[derive(Clone)]
pub struct EconomyService {
    guild_configs: Arc<GuildConfigService>,
    economy_repo: Arc<dyn EconomyRepo>,
    caches: NebulosaCaches,
    translator: Arc<Translator>,
    renderer: Option<Arc<dyn CardRenderPort>>,
    gateway: Option<Arc<dyn DiscordGatewayPort>>,
    audit_repo: Option<Arc<dyn AuditLogRepo>>,
    clock: Arc<dyn ClockPort>,
}

impl fmt::Debug for EconomyService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EconomyService")
            .field("has_renderer", &self.renderer.is_some())
            .field("has_gateway", &self.gateway.is_some())
            .field("has_audit_repo", &self.audit_repo.is_some())
            .finish_non_exhaustive()
    }
}

impl EconomyService {
    /// Creates a new [`EconomyService`] with required config, repository, cache, and i18n dependencies.
    #[must_use]
    pub fn new(
        guild_configs: Arc<GuildConfigService>,
        economy_repo: Arc<dyn EconomyRepo>,
        caches: NebulosaCaches,
        translator: Arc<Translator>,
    ) -> Self {
        Self {
            guild_configs,
            economy_repo,
            caches,
            translator,
            renderer: None,
            gateway: None,
            audit_repo: None,
            clock: Arc::new(SystemClock),
        }
    }

    /// Attaches a [`CardRenderPort`] for rendering `CardKind::Rank`.
    #[must_use]
    pub fn with_renderer(mut self, renderer: Arc<dyn CardRenderPort>) -> Self {
        self.renderer = Some(renderer);
        self
    }

    /// Attaches a [`DiscordGatewayPort`] for level-up role synchronization and announcements.
    #[must_use]
    pub fn with_gateway(mut self, gateway: Arc<dyn DiscordGatewayPort>) -> Self {
        self.gateway = Some(gateway);
        self
    }

    /// Attaches an optional [`AuditLogRepo`] for recording economy milestones.
    #[must_use]
    pub fn with_audit_repo(mut self, audit_repo: Arc<dyn AuditLogRepo>) -> Self {
        self.audit_repo = Some(audit_repo);
        self
    }

    /// Overrides the [`ClockPort`] (useful in deterministic tests).
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn ClockPort>) -> Self {
        self.clock = clock;
        self
    }

    /// Processes `/economy daily` using the rolling 48h grace window across UTC midnights,
    /// persists updates, invalidates cached guild leaderboards, and optionally writes an audit entry.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on clock inversion, config load failure, or storage errors.
    pub async fn claim_daily(
        &self,
        guild_id: GuildId,
        user_id: UserId,
    ) -> Result<DailyClaimOutcome, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        let now_ms = self.clock.now_epoch_ms();
        let mut member = self
            .economy_repo
            .get_member_economy(guild_id, user_id)
            .await?
            .unwrap_or_else(|| MemberEconomy::new(guild_id, user_id, now_ms));

        let result = member.claim_daily(now_ms, cfg.daily_base_coins)?;
        if let DailyClaimResult::Claimed {
            coins_awarded,
            new_balance,
            streak,
            ..
        } = result
        {
            self.economy_repo.upsert_member_economy(&member).await?;
            self.caches.invalidate_guild_leaderboard(guild_id).await;

            if let Some(audit) = &self.audit_repo {
                let entry = AuditLogEntry {
                    id: crate::ids::next_monotonic_id(now_ms),
                    guild_id,
                    kind: "economy.daily".to_owned(),
                    actor_id: Some(user_id),
                    target_user_id: Some(user_id),
                    channel_id: None,
                    summary: format!(
                        "Daily reward claimed (+{coins_awarded} coins, streak {streak}, balance {new_balance})"
                    ),
                    details_json: Some(format!(
                        "{{\"coins_awarded\":{coins_awarded},\"streak\":{streak},\"balance\":{new_balance}}}"
                    )),
                    created_at_epoch_ms: now_ms,
                };
                if let Err(err) = audit.record_audit_log(&entry).await {
                    tracing::warn!(error = %err, %guild_id, %user_id, "failed recording economy.daily audit entry");
                }
            }
        }

        Ok(DailyClaimOutcome {
            locale: cfg.locale,
            result,
            member,
        })
    }

    /// Reads the member's coin balance, XP, level, and daily streak.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if loading guild config or member economy fails.
    pub async fn get_balance(
        &self,
        guild_id: GuildId,
        user_id: UserId,
    ) -> Result<BalanceProfile, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        let now_ms = self.clock.now_epoch_ms();
        let member = self
            .economy_repo
            .get_member_economy(guild_id, user_id)
            .await?
            .unwrap_or_else(|| MemberEconomy::new(guild_id, user_id, now_ms));

        Ok(BalanceProfile {
            locale: cfg.locale,
            coins: member.coins,
            xp: member.xp,
            level: member.level,
            daily_streak: member.daily_streak,
            last_daily_claim_epoch_ms: member.last_daily_claim_epoch_ms,
        })
    }

    /// Returns a deterministically ordered 1-based leaderboard page (`PAGE_SIZE = 10`),
    /// reading from and populating [`NebulosaCaches`].
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Domain`] when `page == 0` or [`AppError::Storage`] on repository failure.
    pub async fn get_leaderboard(
        &self,
        guild_id: GuildId,
        sort: LeaderboardSort,
        page: u32,
    ) -> Result<LeaderboardPage, AppError> {
        let key = LeaderboardKey::new(guild_id, sort, page)?;
        let cfg = self.guild_configs.get_or_default(guild_id).await?;

        if let Some((cached, has_next)) = self.caches.get_leaderboard_page(key).await {
            let entries = (*cached).clone();
            return Ok(LeaderboardPage {
                guild_id,
                locale: cfg.locale,
                sort,
                page,
                entries,
                cache_hit: true,
                has_next,
            });
        }

        let page_size_u32 = u32::try_from(LEADERBOARD_PAGE_SIZE).unwrap_or(10);
        let Some(offset_u32) = (page - 1).checked_mul(page_size_u32) else {
            return Ok(LeaderboardPage {
                guild_id,
                locale: cfg.locale,
                sort,
                page,
                entries: Vec::new(),
                cache_hit: false,
                has_next: false,
            });
        };
        let fetch_limit = page_size_u32.saturating_add(1);
        let mut page_entries = self
            .economy_repo
            .list_leaderboard(guild_id, sort, fetch_limit, offset_u32)
            .await?;
        let has_next = page_entries.len() > LEADERBOARD_PAGE_SIZE;
        page_entries.truncate(LEADERBOARD_PAGE_SIZE);

        self.caches
            .insert_leaderboard_page(key, page_entries.clone(), has_next)
            .await;

        Ok(LeaderboardPage {
            guild_id,
            locale: cfg.locale,
            sort,
            page,
            entries: page_entries,
            cache_hit: false,
            has_next,
        })
    }

    /// Computes exact rank (`None` when `0` XP) and renders `CardKind::Rank` via
    /// [`CardRenderPort`], setting `render_fallback = true` if rendering fails or is unavailable.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if loading guild config, member economy, or leaderboard scores fails.
    pub async fn get_rank_profile_and_card(
        &self,
        guild_id: GuildId,
        target_user_id: UserId,
        display_name: &str,
    ) -> Result<RankProfile, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        let now_ms = self.clock.now_epoch_ms();
        let member = self
            .economy_repo
            .get_member_economy(guild_id, target_user_id)
            .await?
            .unwrap_or_else(|| MemberEconomy::new(guild_id, target_user_id, now_ms));

        let rank = if member.xp == 0 {
            None
        } else {
            let scores = self
                .economy_repo
                .list_all_member_scores(guild_id, LeaderboardSort::Xp)
                .await?;
            compute_rank(&scores, target_user_id)
        };

        let progress_percent = xp_progress_percent(member.level, member.xp, cfg.xp.base_xp);
        let safe_name = sanitize_display_name(display_name, target_user_id);

        let (rendered_card, render_fallback) = if let Some(renderer) = &self.renderer {
            let req = CardRenderRequest {
                guild_id,
                locale: cfg.locale,
                kind: CardKind::Rank {
                    username: safe_name.clone(),
                    level: member.level,
                    xp: member.xp,
                    rank,
                    coins: member.coins,
                    base_xp: cfg.xp.base_xp,
                },
            };
            match renderer.render_card(req).await {
                Ok(card) => (Some(card), false),
                Err(err) => {
                    tracing::warn!(error = %err, %guild_id, %target_user_id, "rank card render failed, using V2 text fallback");
                    (None, true)
                }
            }
        } else {
            (None, true)
        };

        Ok(RankProfile {
            guild_id,
            user_id: target_user_id,
            display_name: safe_name,
            locale: cfg.locale,
            coins: member.coins,
            xp: member.xp,
            level: member.level,
            rank,
            progress_percent,
            rendered_card,
            render_fallback,
        })
    }

    /// Evaluates anti-spam eligibility via [`nebulosa_domain::XpConfig::is_message_eligible`],
    /// awards message XP, invalidates leaderboard cache, synchronizes configured level roles on
    /// level-up, and announces `economy-level-up` to `notify_channel_id.unwrap_or(channel_id)`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if loading config/member economy or persisting XP fails.
    pub async fn award_message_xp(
        &self,
        guild_id: GuildId,
        user_id: UserId,
        channel_id: ChannelId,
        content: &str,
        is_bot: bool,
        member_current_role_ids: &[RoleId],
    ) -> Result<MessageXpOutcome, AppError> {
        if is_bot {
            return Ok(MessageXpOutcome::Ignored {
                reason: XpIgnoreReason::Bot,
            });
        }

        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        if !cfg.xp.enabled {
            return Ok(MessageXpOutcome::Ignored {
                reason: XpIgnoreReason::Disabled,
            });
        }
        if cfg.xp.ignored_channels.contains(&channel_id) {
            return Ok(MessageXpOutcome::Ignored {
                reason: XpIgnoreReason::IgnoredChannel,
            });
        }
        if content.trim().chars().count() < cfg.xp.min_chars {
            return Ok(MessageXpOutcome::Ignored {
                reason: XpIgnoreReason::TooShort,
            });
        }

        let now_ms = self.clock.now_epoch_ms();
        let mut member = self
            .economy_repo
            .get_member_economy(guild_id, user_id)
            .await?
            .unwrap_or_else(|| MemberEconomy::new(guild_id, user_id, now_ms));

        let elapsed_secs = member
            .last_xp_epoch_ms
            .map(|last| u64::try_from(now_ms.saturating_sub(last).max(0)).unwrap_or(0) / 1_000);

        if !cfg
            .xp
            .is_message_eligible(content, channel_id, is_bot, elapsed_secs)
        {
            return Ok(MessageXpOutcome::Ignored {
                reason: XpIgnoreReason::Cooldown,
            });
        }

        let xp_gained = u64::from(cfg.xp.xp_per_message);
        let leveled_up = member.award_xp(xp_gained, cfg.xp.base_xp, now_ms);

        self.economy_repo.upsert_member_economy(&member).await?;
        self.caches.invalidate_guild_leaderboard(guild_id).await;

        let rewards = if let Some(new_level) = leveled_up {
            self.apply_level_up_rewards(
                &cfg,
                guild_id,
                user_id,
                channel_id,
                &member,
                new_level,
                member_current_role_ids,
                now_ms,
            )
            .await
        } else {
            LevelUpRewards::default()
        };

        Ok(MessageXpOutcome::Awarded {
            locale: cfg.locale,
            xp_gained,
            member,
            leveled_up,
            added_roles: rewards.added_roles,
            removed_roles: rewards.removed_roles,
            announced_channel_id: rewards.announced_channel_id,
            gateway_error: rewards.gateway_error,
        })
    }

    #[expect(clippy::too_many_arguments)]
    async fn apply_level_up_rewards(
        &self,
        cfg: &nebulosa_domain::GuildConfig,
        guild_id: GuildId,
        user_id: UserId,
        channel_id: ChannelId,
        member: &MemberEconomy,
        new_level: u32,
        member_current_role_ids: &[RoleId],
        now_ms: i64,
    ) -> LevelUpRewards {
        let target_roles = cfg.xp.roles_for_level(new_level);
        let configured_roles: BTreeSet<RoleId> =
            cfg.xp.level_roles.iter().map(|tier| tier.role_id).collect();
        let current_set: BTreeSet<RoleId> = member_current_role_ids.iter().copied().collect();
        let target_set: BTreeSet<RoleId> = target_roles.iter().copied().collect();

        let mut added_roles = Vec::new();
        for role_id in &target_roles {
            if !current_set.contains(role_id) && !added_roles.contains(role_id) {
                added_roles.push(*role_id);
            }
        }
        let removed_roles: Vec<RoleId> = configured_roles
            .into_iter()
            .filter(|role_id| current_set.contains(role_id) && !target_set.contains(role_id))
            .collect();

        let mut announced_channel_id = None;
        let mut gateway_errors = Vec::new();

        if let Some(gateway) = &self.gateway {
            if !added_roles.is_empty() || !removed_roles.is_empty() {
                let reason = format!("Nebulosa XP level-up to level {new_level}");
                if let Err(err) = gateway
                    .sync_member_roles(guild_id, user_id, &added_roles, &removed_roles, &reason)
                    .await
                {
                    tracing::warn!(error = %err, %guild_id, %user_id, new_level, "failed syncing level roles");
                    gateway_errors.push(err.to_string());
                }
            }

            let notify_channel = cfg.xp.notify_channel_id.unwrap_or(channel_id);
            let user_mention = format!("<@{}>", user_id.get());
            let mut args = FluentArgs::new();
            args.set("user", user_mention.as_str());
            args.set("level", new_level);
            let message = self
                .translator
                .translate(cfg.locale, "economy-level-up", Some(&args))
                .unwrap_or_else(|_| format!("{user_mention} reached level {new_level}!"));

            match gateway
                .send_channel_message(guild_id, notify_channel, &message)
                .await
            {
                Ok(_) => announced_channel_id = Some(notify_channel),
                Err(err) => {
                    tracing::warn!(error = %err, %guild_id, %notify_channel, new_level, "failed announcing level-up");
                    gateway_errors.push(err.to_string());
                }
            }
        }

        if let Some(audit) = &self.audit_repo {
            let entry = AuditLogEntry {
                id: crate::ids::next_monotonic_id(now_ms),
                guild_id,
                kind: "economy.level_up".to_owned(),
                actor_id: Some(user_id),
                target_user_id: Some(user_id),
                channel_id: Some(channel_id),
                summary: format!("Member ascended to level {new_level} ({} XP)", member.xp),
                details_json: Some(format!(
                    "{{\"level\":{new_level},\"xp\":{},\"added_roles\":{},\"removed_roles\":{}}}",
                    member.xp,
                    added_roles.len(),
                    removed_roles.len()
                )),
                created_at_epoch_ms: now_ms,
            };
            if let Err(err) = audit.record_audit_log(&entry).await {
                tracing::warn!(error = %err, %guild_id, %user_id, "failed recording economy.level_up audit entry");
            }
        }

        LevelUpRewards {
            added_roles,
            removed_roles,
            announced_channel_id,
            gateway_error: (!gateway_errors.is_empty()).then(|| gateway_errors.join("; ")),
        }
    }
}

#[derive(Default)]
struct LevelUpRewards {
    added_roles: Vec<RoleId>,
    removed_roles: Vec<RoleId>,
    announced_channel_id: Option<ChannelId>,
    gateway_error: Option<String>,
}

/// Randomness port allowing deterministic stub injection for `/fun` commands.
pub trait RngPort: Send + Sync {
    /// Returns a pseudo-random `u64` sample.
    fn next_u64(&self) -> u64;
}

/// Standard-library non-cryptographic RNG backed by `RandomState` + `AtomicU64` (zero extra crates).
#[derive(Debug, Default)]
pub struct StdRandomRng {
    counter: AtomicU64,
}

impl RngPort for StdRandomRng {
    fn next_u64(&self) -> u64 {
        let seq = self.counter.fetch_add(1, Ordering::Relaxed);
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(seq);
        hasher.write_i64(SystemClock.now_epoch_ms());
        hasher.finish()
    }
}

/// Deterministic cycling [`RngPort`] implementation for repeatable unit and integration tests.
#[derive(Debug)]
pub struct DeterministicRng {
    samples: Vec<u64>,
    cursor: AtomicUsize,
}

impl DeterministicRng {
    /// Creates a [`DeterministicRng`] cycling through `samples` (falls back to `[0]` if empty).
    #[must_use]
    pub fn new(samples: Vec<u64>) -> Self {
        let safe = if samples.is_empty() { vec![0] } else { samples };
        Self {
            samples: safe,
            cursor: AtomicUsize::new(0),
        }
    }
}

impl RngPort for DeterministicRng {
    fn next_u64(&self) -> u64 {
        let idx = self.cursor.fetch_add(1, Ordering::Relaxed) % self.samples.len();
        self.samples[idx]
    }
}

/// Result of [`FunService::roll_dice`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiceRollOutcome {
    /// Number of sides per die.
    pub sides: u32,
    /// Number of dice rolled.
    pub count: u32,
    /// Individual die face results (`1..=sides`).
    pub rolls: Vec<u32>,
    /// Sum of all rolled dice.
    pub total: u64,
}

/// Result of [`FunService::roll_banana`].
#[derive(Debug, Clone, PartialEq)]
pub struct BananaOutcome {
    /// Active guild locale.
    pub locale: Locale,
    /// Rolled domain variant and centimeter length.
    pub roll: BananaRoll,
    /// Localized summary copy (`banana-normal` or `banana-dorada`).
    pub message: String,
    /// Rendered visual card (`AnimatedWebp` or `Png`), if rendering succeeded.
    pub rendered_card: Option<RenderedCard>,
    /// `true` when rendering failed or no renderer was attached, requiring V2 text fallback.
    pub render_fallback: bool,
}

/// Result of [`FunService::ask_8ball`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EightBallOutcome {
    /// Active guild locale.
    pub locale: Locale,
    /// Sanitized question text.
    pub question: String,
    /// Selected localized 8-ball oracle answer.
    pub answer: String,
    /// Localized `fun-8ball-answer` formatted output.
    pub formatted_message: String,
}

const EIGHT_BALL_EN: [&str; 12] = [
    "All telemetry aligns — yes.",
    "Solar winds favor that path.",
    "Confirmed across every star chart.",
    "Probability exceeds 99%.",
    "Signals are hazy; re-scan in a moment.",
    "Orbit unstable — ask again later.",
    "Cannot verify from this sector.",
    "Nebula interference blocks the reading.",
    "Trajectory points to no.",
    "Shields advise against it.",
    "Zero resonance detected.",
    "Unlikely under current cosmic coordinates.",
];

const EIGHT_BALL_ES: [&str; 12] = [
    "Toda la telemetría coincide: sí.",
    "Los vientos solares favorecen ese rumbo.",
    "Confirmado en todas las cartas estelares.",
    "Probabilidad superior al 99%.",
    "Señal difusa; vuelve a escanear en un momento.",
    "Órbita inestable; pregunta de nuevo más tarde.",
    "No es posible verificarlo desde este sector.",
    "La interferencia nebular bloquea la lectura.",
    "La trayectoria apunta a que no.",
    "Los escudos recomiendan evitarlo.",
    "Resonancia nula detectada.",
    "Muy poco probable bajo estas coordenadas cósmicas.",
];

const EIGHT_BALL_JA: [&str; 12] = [
    "全テレメトリが一致しています。はい。",
    "太陽風がその進路を後押ししています。",
    "すべての星図で確認済みです。",
    "成功確率は 99% 以上です。",
    "信号が曖昧です。少し置いて再スキャンしてください。",
    "軌道が不安定です。あとでもう一度尋ねてください。",
    "このセクターからは判定できません。",
    "星雲の干渉により読み取れません。",
    "軌道予測は「いいえ」を示しています。",
    "シールドが回避を推奨しています。",
    "共鳴反応は検出されませんでした。",
    "現在の宇宙座標では望み薄です。",
];

const EIGHT_BALL_ZH_CN: [&str; 12] = [
    "全部遥测信号一致：是的。",
    "太阳风正护送你走向这个方向。",
    "所有星图均已确认。",
    "成功概率超过 99%。",
    "信号略显模糊，请稍后重新扫描。",
    "当前轨道不稳定，请稍后再问。",
    "无法从当前星区验证该结果。",
    "星云干扰遮蔽了读数。",
    "轨迹预测指向否定。",
    "护盾系统建议不要这样做。",
    "未检测到任何共鸣信号。",
    "在当前宇宙坐标下可能性极低。",
];

/// Application service implementing `/fun` (`dice`, `banana`, `8ball`).
#[derive(Clone)]
pub struct FunService {
    guild_configs: Arc<GuildConfigService>,
    translator: Arc<Translator>,
    renderer: Option<Arc<dyn CardRenderPort>>,
    rng: Arc<dyn RngPort>,
}

impl fmt::Debug for FunService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FunService")
            .field("has_renderer", &self.renderer.is_some())
            .finish_non_exhaustive()
    }
}

impl FunService {
    /// Creates a new [`FunService`] using [`StdRandomRng`] by default.
    #[must_use]
    pub fn new(guild_configs: Arc<GuildConfigService>, translator: Arc<Translator>) -> Self {
        Self {
            guild_configs,
            translator,
            renderer: None,
            rng: Arc::new(StdRandomRng::default()),
        }
    }

    /// Attaches a [`CardRenderPort`] for `/fun banana` Animated WebP rendering.
    #[must_use]
    pub fn with_renderer(mut self, renderer: Arc<dyn CardRenderPort>) -> Self {
        self.renderer = Some(renderer);
        self
    }

    /// Overrides the [`RngPort`] implementation (for deterministic testing).
    #[must_use]
    pub fn with_rng(mut self, rng: Arc<dyn RngPort>) -> Self {
        self.rng = rng;
        self
    }

    /// Rolls `count` dice each with `sides` faces (`sides` in `2..=10_000`, `count` in `1..=25`).
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Domain`] if `sides` or `count` is outside valid bounds.
    pub fn roll_dice(&self, sides: u32, count: u32) -> Result<DiceRollOutcome, AppError> {
        if !(2..=MAX_DICE_SIDES).contains(&sides) {
            return Err(AppError::Domain(DomainError::Validation(format!(
                "dice sides must be between 2 and {MAX_DICE_SIDES}"
            ))));
        }
        if !(1..=MAX_DICE_COUNT).contains(&count) {
            return Err(AppError::Domain(DomainError::Validation(format!(
                "dice count must be between 1 and {MAX_DICE_COUNT}"
            ))));
        }

        let mut rolls = Vec::with_capacity(count as usize);
        let mut total = 0_u64;
        for _ in 0..count {
            let face = u32::try_from(self.rng.next_u64() % u64::from(sides))
                .unwrap_or(0)
                .saturating_add(1);
            rolls.push(face);
            total = total.saturating_add(u64::from(face));
        }

        Ok(DiceRollOutcome {
            sides,
            count,
            rolls,
            total,
        })
    }

    /// Executes `/fun banana` strictly reusing [`BananaRoll::from_samples`], isolating the 1%
    /// `Dorada` pool (`dorada.webp`, `30cm`) from the 99% `NORMAL_POOL` (`banana_01..05.webp`, `5..=25cm`),
    /// and rendering `CardKind::Banana` with graceful fallback if the renderer fails.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if loading guild configuration fails.
    pub async fn roll_banana(
        &self,
        guild_id: GuildId,
        username: &str,
    ) -> Result<BananaOutcome, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        let rarity_pct = u8::try_from(self.rng.next_u64() % 100).unwrap_or(1);
        let normal_index = usize::try_from(self.rng.next_u64() % 5).unwrap_or(0);
        let length_sample = u16::try_from(self.rng.next_u64() % 21).unwrap_or(0);

        let roll = BananaRoll::from_samples(rarity_pct, normal_index, length_sample);
        let safe_name = sanitize_name_or_default(username, "Traveler");
        let is_dorada = roll.variant.is_dorada();
        let asset_filename = roll.variant.asset_filename();

        let mut args = FluentArgs::new();
        args.set("user", safe_name.as_str());
        args.set("length", roll.length_cm);
        let key = if is_dorada {
            "banana-dorada"
        } else {
            "banana-normal"
        };
        let message = self
            .translator
            .translate(cfg.locale, key, Some(&args))
            .unwrap_or_else(|_| format!("{safe_name} rolled {} cm!", roll.length_cm));

        let (rendered_card, render_fallback) = if let Some(renderer) = &self.renderer {
            let req = CardRenderRequest {
                guild_id,
                locale: cfg.locale,
                kind: CardKind::Banana {
                    username: safe_name,
                    asset_filename: asset_filename.to_owned(),
                    length_cm: roll.length_cm,
                    is_dorada,
                },
            };
            match renderer.render_card(req).await {
                Ok(card) => (Some(card), false),
                Err(err) => {
                    tracing::warn!(error = %err, %guild_id, "banana card render failed, using V2 text fallback");
                    (None, true)
                }
            }
        } else {
            (None, true)
        };

        Ok(BananaOutcome {
            locale: cfg.locale,
            roll,
            message,
            rendered_card,
            render_fallback,
        })
    }

    /// Evaluates `/fun 8ball` in the guild's configured locale.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Domain`] if `question` is empty or exceeds [`MAX_8BALL_QUESTION_CHARS`].
    pub async fn ask_8ball(
        &self,
        guild_id: GuildId,
        question: &str,
    ) -> Result<EightBallOutcome, AppError> {
        let trimmed = question.trim();
        if trimmed.is_empty() {
            return Err(AppError::Domain(DomainError::Validation(
                "8-ball question cannot be empty".to_owned(),
            )));
        }
        if trimmed.chars().count() > MAX_8BALL_QUESTION_CHARS {
            return Err(AppError::Domain(DomainError::Validation(format!(
                "8-ball question cannot exceed {MAX_8BALL_QUESTION_CHARS} characters"
            ))));
        }

        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        let pool = match cfg.locale {
            Locale::En => &EIGHT_BALL_EN,
            Locale::Es => &EIGHT_BALL_ES,
            Locale::Ja => &EIGHT_BALL_JA,
            Locale::ZhCn => &EIGHT_BALL_ZH_CN,
        };
        let idx = usize::try_from(self.rng.next_u64() % (pool.len() as u64)).unwrap_or(0);
        let answer = pool[idx];

        let mut args = FluentArgs::new();
        args.set("answer", answer);
        let formatted_message = self
            .translator
            .translate(cfg.locale, "fun-8ball-answer", Some(&args))
            .unwrap_or_else(|_| format!("8-Ball: {answer}"));

        Ok(EightBallOutcome {
            locale: cfg.locale,
            question: trimmed.to_owned(),
            answer: answer.to_owned(),
            formatted_message,
        })
    }
}

fn sanitize_display_name(raw: &str, user_id: UserId) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        format!("User {}", user_id.get())
    } else {
        trimmed.chars().take(64).collect()
    }
}

fn sanitize_name_or_default(raw: &str, default: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        default.to_owned()
    } else {
        trimmed.chars().take(64).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use nebulosa_domain::{
        BananaVariant, DAILY_COOLDOWN_MS, DAILY_GRACE_WINDOW_MS, GuildConfig, LevelRoleMode,
        LevelRoleTier, MessageId, sort_leaderboard,
    };

    use super::*;
    use crate::{BoxFuture, CardFormat, EconomyRepo, GuildConfigRepo};

    #[derive(Default)]
    struct InMemoryGuildRepo {
        configs: Mutex<HashMap<GuildId, GuildConfig>>,
    }

    impl GuildConfigRepo for InMemoryGuildRepo {
        fn get_guild_config(
            &self,
            guild_id: GuildId,
        ) -> BoxFuture<'_, Result<Option<GuildConfig>, AppError>> {
            Box::pin(async move {
                let guard = self
                    .configs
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
                    .configs
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                guard.insert(config.guild_id, config.clone());
                Ok(())
            })
        }
    }

    #[derive(Default)]
    struct InMemoryEconomyRepo {
        rows: Mutex<HashMap<(GuildId, UserId), MemberEconomy>>,
    }

    impl EconomyRepo for InMemoryEconomyRepo {
        fn get_member_economy(
            &self,
            guild_id: GuildId,
            user_id: UserId,
        ) -> BoxFuture<'_, Result<Option<MemberEconomy>, AppError>> {
            Box::pin(async move {
                let guard = self
                    .rows
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                Ok(guard.get(&(guild_id, user_id)).cloned())
            })
        }

        fn upsert_member_economy<'a>(
            &'a self,
            member: &'a MemberEconomy,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                let mut guard = self
                    .rows
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                guard.insert((member.guild_id, member.user_id), member.clone());
                Ok(())
            })
        }

        fn list_leaderboard(
            &self,
            guild_id: GuildId,
            sort: LeaderboardSort,
            limit: u32,
            offset: u32,
        ) -> BoxFuture<'_, Result<Vec<LeaderboardEntry>, AppError>> {
            Box::pin(async move {
                let mut all = self.list_all_member_scores(guild_id, sort).await?;
                sort_leaderboard(&mut all);
                Ok(all
                    .into_iter()
                    .skip(offset as usize)
                    .take(limit as usize)
                    .collect())
            })
        }

        fn list_all_member_scores(
            &self,
            guild_id: GuildId,
            sort: LeaderboardSort,
        ) -> BoxFuture<'_, Result<Vec<LeaderboardEntry>, AppError>> {
            Box::pin(async move {
                let guard = self
                    .rows
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                let mut out: Vec<LeaderboardEntry> = guard
                    .values()
                    .filter(|m| m.guild_id == guild_id)
                    .map(|m| LeaderboardEntry {
                        user_id: m.user_id,
                        score: match sort {
                            LeaderboardSort::Xp => m.xp,
                            LeaderboardSort::Coins => m.coins,
                        },
                        level: m.level,
                        updated_at_epoch_ms: m.updated_at_epoch_ms,
                        rank: None,
                    })
                    .collect();
                sort_leaderboard(&mut out);
                Ok(out)
            })
        }
    }

    struct MutableClock(Mutex<i64>);

    impl MutableClock {
        fn new(now_ms: i64) -> Self {
            Self(Mutex::new(now_ms))
        }

        fn advance(&self, delta_ms: i64) {
            if let Ok(mut guard) = self.0.lock() {
                *guard += delta_ms;
            }
        }
    }

    impl ClockPort for MutableClock {
        fn now_epoch_ms(&self) -> i64 {
            self.0.lock().map_or(0, |g| *g)
        }
    }

    type RecordedRoleSync = (UserId, Vec<RoleId>, Vec<RoleId>);

    #[derive(Default)]
    struct SpyGateway {
        role_syncs: Mutex<Vec<RecordedRoleSync>>,
        messages: Mutex<Vec<(ChannelId, String)>>,
    }

    impl DiscordGatewayPort for SpyGateway {
        fn send_channel_message<'a>(
            &'a self,
            _guild_id: GuildId,
            channel_id: ChannelId,
            text: &'a str,
        ) -> BoxFuture<'a, Result<MessageId, AppError>> {
            Box::pin(async move {
                let mut guard = self
                    .messages
                    .lock()
                    .map_err(|e| AppError::Discord(e.to_string()))?;
                guard.push((channel_id, text.to_owned()));
                Ok(MessageId::new(100)?)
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
            user_id: UserId,
            add_roles: &'a [RoleId],
            remove_roles: &'a [RoleId],
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                let mut guard = self
                    .role_syncs
                    .lock()
                    .map_err(|e| AppError::Discord(e.to_string()))?;
                guard.push((user_id, add_roles.to_vec(), remove_roles.to_vec()));
                Ok(())
            })
        }
    }

    struct StubRenderer {
        fail: bool,
    }

    impl CardRenderPort for StubRenderer {
        fn supports_animated_webp(&self) -> bool {
            true
        }

        fn render_card(
            &self,
            _request: CardRenderRequest,
        ) -> BoxFuture<'_, Result<RenderedCard, AppError>> {
            Box::pin(async move {
                if self.fail {
                    Err(AppError::Render("simulated render error".to_owned()))
                } else {
                    Ok(RenderedCard {
                        bytes: b"RIFF0000WEBPVP8X".to_vec(),
                        format: CardFormat::AnimatedWebp,
                    })
                }
            })
        }
    }

    #[tokio::test]
    async fn daily_leaderboard_cache_invalidation_and_rank_work()
    -> Result<(), Box<dyn std::error::Error>> {
        let gid = GuildId::new(1)?;
        let u1 = UserId::new(10)?;
        let u2 = UserId::new(20)?;
        let u_zero = UserId::new(30)?;
        let guild_repo = Arc::new(InMemoryGuildRepo::default());
        let econ_repo = Arc::new(InMemoryEconomyRepo::default());
        let caches = NebulosaCaches::default();
        let translator = Arc::new(Translator::new()?);
        let clock = Arc::new(MutableClock::new(1_700_000_000_000));

        let configs = Arc::new(GuildConfigService::new(guild_repo, caches.clone()));
        let service = EconomyService::new(
            configs,
            Arc::clone(&econ_repo) as Arc<dyn EconomyRepo>,
            caches.clone(),
            translator,
        )
        .with_renderer(Arc::new(StubRenderer { fail: false }))
        .with_clock(Arc::clone(&clock) as Arc<dyn ClockPort>);

        let first = service.claim_daily(gid, u1).await?;
        assert!(matches!(
            first.result,
            DailyClaimResult::Claimed {
                coins_awarded: 100,
                streak: 1,
                ..
            }
        ));
        let cooldown = service.claim_daily(gid, u1).await?;
        assert!(matches!(cooldown.result, DailyClaimResult::Cooldown { .. }));

        // Populate page 1 cache, then mutate u2 and confirm cache invalidated.
        let p1 = service
            .get_leaderboard(gid, LeaderboardSort::Coins, 1)
            .await?;
        assert!(!p1.cache_hit);
        assert_eq!(p1.entries.len(), 1);
        let p1_cached = service
            .get_leaderboard(gid, LeaderboardSort::Coins, 1)
            .await?;
        assert!(p1_cached.cache_hit);

        clock.advance(DAILY_GRACE_WINDOW_MS - 60_000);
        let u1_second = service.claim_daily(gid, u1).await?;
        assert!(matches!(
            u1_second.result,
            DailyClaimResult::Claimed {
                coins_awarded: 110,
                streak: 2,
                ..
            }
        ));
        let u2_first = service.claim_daily(gid, u2).await?;
        assert!(matches!(
            u2_first.result,
            DailyClaimResult::Claimed {
                coins_awarded: 100,
                ..
            }
        ));

        clock.advance(DAILY_COOLDOWN_MS);
        let p1_after = service
            .get_leaderboard(gid, LeaderboardSort::Coins, 1)
            .await?;
        assert!(!p1_after.cache_hit);
        assert_eq!(p1_after.entries.len(), 2);
        assert_eq!(p1_after.entries[0].user_id, u1);

        let zero_rank = service
            .get_rank_profile_and_card(gid, u_zero, "ZeroUser")
            .await?;
        assert_eq!(zero_rank.rank, None);
        assert!(!zero_rank.render_fallback);
        assert!(zero_rank.rendered_card.is_some());
        Ok(())
    }

    fn build_xp_test_config(
        gid: GuildId,
        ignored_ch: ChannelId,
        notify_ch: ChannelId,
        r1: RoleId,
        r2: RoleId,
    ) -> GuildConfig {
        let mut cfg = GuildConfig::new(gid);
        cfg.locale = Locale::En;
        cfg.xp.xp_per_message = 100;
        cfg.xp.cooldown_secs = 60;
        cfg.xp.min_chars = 3;
        cfg.xp.base_xp = 100;
        cfg.xp.ignored_channels.insert(ignored_ch);
        cfg.xp.notify_channel_id = Some(notify_ch);
        cfg.xp.level_role_mode = LevelRoleMode::HighestOnly;
        cfg.xp.level_roles = vec![
            LevelRoleTier {
                level: 1,
                role_id: r1,
            },
            LevelRoleTier {
                level: 2,
                role_id: r2,
            },
        ];
        cfg
    }

    #[tokio::test]
    async fn xp_anti_spam_and_level_roles_hold() -> Result<(), Box<dyn std::error::Error>> {
        let gid = GuildId::new(2)?;
        let uid = UserId::new(77)?;
        let active_ch = ChannelId::new(10)?;
        let ignored_ch = ChannelId::new(11)?;
        let notify_ch = ChannelId::new(12)?;
        let r1 = RoleId::new(501)?;
        let r2 = RoleId::new(502)?;
        let unrelated_role = RoleId::new(999)?;

        let guild_repo = Arc::new(InMemoryGuildRepo::default());
        let cfg = build_xp_test_config(gid, ignored_ch, notify_ch, r1, r2);
        guild_repo.upsert_guild_config(&cfg).await?;

        let caches = NebulosaCaches::default();
        let configs = Arc::new(GuildConfigService::new(guild_repo, caches.clone()));
        let econ_repo = Arc::new(InMemoryEconomyRepo::default());
        let translator = Arc::new(Translator::new()?);
        let gateway = Arc::new(SpyGateway::default());
        let clock = Arc::new(MutableClock::new(1_700_000_000_000));

        let econ = EconomyService::new(configs, econ_repo, caches, translator)
            .with_gateway(Arc::clone(&gateway) as Arc<dyn DiscordGatewayPort>)
            .with_clock(Arc::clone(&clock) as Arc<dyn ClockPort>);

        assert!(matches!(
            econ.award_message_xp(gid, uid, active_ch, "hello", true, &[])
                .await?,
            MessageXpOutcome::Ignored {
                reason: XpIgnoreReason::Bot
            }
        ));
        assert!(matches!(
            econ.award_message_xp(gid, uid, ignored_ch, "hello", false, &[])
                .await?,
            MessageXpOutcome::Ignored {
                reason: XpIgnoreReason::IgnoredChannel
            }
        ));
        assert!(matches!(
            econ.award_message_xp(gid, uid, active_ch, "hi", false, &[])
                .await?,
            MessageXpOutcome::Ignored {
                reason: XpIgnoreReason::TooShort
            }
        ));

        let lvl1 = econ
            .award_message_xp(gid, uid, active_ch, "hello world", false, &[unrelated_role])
            .await?;
        assert!(matches!(
            lvl1,
            MessageXpOutcome::Awarded {
                leveled_up: Some(1),
                announced_channel_id: Some(ch),
                ..
            } if ch == notify_ch
        ));

        assert!(matches!(
            econ.award_message_xp(
                gid,
                uid,
                active_ch,
                "second msg",
                false,
                &[unrelated_role, r1]
            )
            .await?,
            MessageXpOutcome::Ignored {
                reason: XpIgnoreReason::Cooldown
            }
        ));

        clock.advance(61_000);
        let _ = econ
            .award_message_xp(gid, uid, active_ch, "msg two", false, &[unrelated_role, r1])
            .await?;
        clock.advance(61_000);
        let lvl2 = econ
            .award_message_xp(
                gid,
                uid,
                active_ch,
                "msg three",
                false,
                &[unrelated_role, r1],
            )
            .await?;
        match lvl2 {
            MessageXpOutcome::Awarded {
                leveled_up,
                added_roles,
                removed_roles,
                ..
            } => {
                assert_eq!(leveled_up, Some(2));
                assert_eq!(added_roles, vec![r2]);
                assert_eq!(removed_roles, vec![r1]);
            }
            MessageXpOutcome::Ignored { .. } => return Err("expected XP award".into()),
        }
        Ok(())
    }

    #[tokio::test]
    async fn banana_pool_isolation_dice_and_8ball_work() -> Result<(), Box<dyn std::error::Error>> {
        let gid = GuildId::new(2)?;
        let guild_repo = Arc::new(InMemoryGuildRepo::default());
        let caches = NebulosaCaches::default();
        let configs = Arc::new(GuildConfigService::new(guild_repo, caches));
        let translator = Arc::new(Translator::new()?);

        let fun_dorada = FunService::new(Arc::clone(&configs), Arc::clone(&translator))
            .with_renderer(Arc::new(StubRenderer { fail: true }))
            .with_rng(Arc::new(DeterministicRng::new(vec![0, 3, 12])));
        let dorada = fun_dorada.roll_banana(gid, "NebulaUser").await?;
        assert_eq!(dorada.roll.variant, BananaVariant::Dorada);
        assert_eq!(dorada.roll.length_cm, 30);
        assert!(dorada.render_fallback);
        assert!(dorada.rendered_card.is_none());

        let fun_normal = FunService::new(configs, translator)
            .with_rng(Arc::new(DeterministicRng::new(vec![1, 2, 10])));
        let normal = fun_normal.roll_banana(gid, "NebulaUser").await?;
        assert!(!normal.roll.variant.is_dorada());
        assert_eq!(normal.roll.variant, BananaVariant::Banana03);
        assert_eq!(normal.roll.length_cm, 15);

        let dice = fun_normal.roll_dice(6, 3)?;
        assert_eq!(dice.rolls.len(), 3);
        assert!(dice.rolls.iter().all(|&r| (1..=6).contains(&r)));

        let eight_ball = fun_normal.ask_8ball(gid, "Will tests pass?").await?;
        assert_ne!(eight_ball.answer, "");
        Ok(())
    }

    #[tokio::test]
    async fn leaderboard_cache_hit_preserves_exact_has_next_on_page_boundary()
    -> Result<(), Box<dyn std::error::Error>> {
        let gid = GuildId::new(77)?;
        let guild_repo = Arc::new(InMemoryGuildRepo::default());
        let econ_repo = Arc::new(InMemoryEconomyRepo::default());
        let caches = NebulosaCaches::new(16, 64);
        let translator = Arc::new(Translator::new()?);
        let svc = EconomyService::new(
            Arc::new(GuildConfigService::new(guild_repo, caches.clone())),
            Arc::clone(&econ_repo) as Arc<dyn EconomyRepo>,
            caches,
            translator,
        );

        // Exactly 10 entries (exact multiple of LEADERBOARD_PAGE_SIZE): has_next must stay false on hit.
        for i in 1_u64..=10 {
            let mut m = MemberEconomy::new(gid, UserId::new(i)?, 1_000);
            m.xp = i * 10;
            econ_repo.upsert_member_economy(&m).await?;
        }

        let miss_10 = svc.get_leaderboard(gid, LeaderboardSort::Xp, 1).await?;
        assert!(!miss_10.cache_hit);
        assert_eq!(miss_10.entries.len(), 10);
        assert!(!miss_10.has_next);

        let hit_10 = svc.get_leaderboard(gid, LeaderboardSort::Xp, 1).await?;
        assert!(hit_10.cache_hit);
        assert_eq!(hit_10.entries.len(), 10);
        assert!(!hit_10.has_next);

        // Add 11th member and invalidate: has_next must be true on both miss and hit.
        let mut m11 = MemberEconomy::new(gid, UserId::new(11)?, 1_000);
        m11.xp = 110;
        econ_repo.upsert_member_economy(&m11).await?;
        svc.caches.invalidate_guild_leaderboard(gid).await;

        let miss_11 = svc.get_leaderboard(gid, LeaderboardSort::Xp, 1).await?;
        assert!(!miss_11.cache_hit);
        assert!(miss_11.has_next);

        let hit_11 = svc.get_leaderboard(gid, LeaderboardSort::Xp, 1).await?;
        assert!(hit_11.cache_hit);
        assert!(hit_11.has_next);
        Ok(())
    }
}
