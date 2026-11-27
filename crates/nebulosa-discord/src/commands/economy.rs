//! Economy, XP, daily, rank, and leaderboard commands (Phase 7).

use std::fmt::Write as _;
use std::sync::Arc;

use nebulosa_app::economy_fun::{
    BalanceProfile, DailyClaimOutcome, EconomyService, LeaderboardPage, MessageXpOutcome,
    RankProfile,
};
use nebulosa_app::{CardFormat, FluentArgs, Translator};
use nebulosa_domain::{ChannelId, DailyClaimResult, GuildId, LeaderboardSort, RoleId, UserId};
use twilight_cache_inmemory::DefaultInMemoryCache;
use twilight_interactions::command::{
    CommandInputData, CommandModel, CommandOption, CreateCommand, CreateOption, DescLocalizations,
    ResolvedUser,
};
use twilight_model::application::command::Command;
use twilight_model::application::interaction::Interaction;
use twilight_model::application::interaction::application_command::CommandData;
use twilight_model::application::interaction::message_component::MessageComponentInteractionData;
use twilight_model::channel::Message;
use twilight_model::channel::message::component::{ButtonStyle, SeparatorSpacingSize};
use twilight_model::channel::message::{Component, MessageFlags};
use twilight_model::http::attachment::Attachment;
use twilight_model::http::interaction::InteractionResponse;
use twilight_model::id::Id;
use twilight_model::id::marker::GuildMarker;
use twilight_model::user::User;
use twilight_util::builder::interaction_response::ChannelMessageBuilder;
use twilight_util::builder::message::{
    ActionRowBuilder, ButtonBuilder, ContainerBuilder, SeparatorBuilder, TextDisplayBuilder,
};

use crate::commands::setup::{interaction_channel_id, tr};
use crate::components::{
    NEBULOSA_ACCENT_COLOR, NEBULOSA_SUCCESS_ACCENT_COLOR, NEBULOSA_WARN_ACCENT_COLOR,
    build_v2_card_attachment_components, truncate_chars, v2_channel_response, v2_update_response,
    validate_v2_components,
};
use crate::{BotDependencies, DiscordError};

/// Prefix for `/economy` leaderboard pagination buttons (`v2:economy:lb:<sort>:<page>`).
pub const CID_ECONOMY_LB_PREFIX: &str = "v2:economy:lb:";

fn economy_desc_localizations() -> DescLocalizations {
    DescLocalizations::new(
        "Claim daily coins, check balances, view rank cards, and browse the server leaderboard",
        [
            (
                "es-ES",
                "Reclama monedas diarias, consulta balances, tarjetas de rango y la clasificación",
            ),
            (
                "es-419",
                "Reclama monedas diarias, consulta balances, tarjetas de rango y la clasificación",
            ),
            (
                "ja",
                "デイリー報酬、所持コイン、ランクカード、サーバーランキングを確認します",
            ),
            ("zh-CN", "领取每日金币、查看余额、等级卡片与服务器排行榜"),
        ],
    )
}

/// Leaderboard ranking dimension (`xp` or `coins`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, CommandOption, CreateOption)]
pub enum LeaderboardSortChoice {
    /// Rank members by accumulated XP.
    #[option(name = "XP", value = "xp")]
    Xp,
    /// Rank members by coin balance.
    #[option(name = "Coins", value = "coins")]
    Coins,
}

impl From<LeaderboardSortChoice> for LeaderboardSort {
    fn from(choice: LeaderboardSortChoice) -> Self {
        match choice {
            LeaderboardSortChoice::Xp => Self::Xp,
            LeaderboardSortChoice::Coins => Self::Coins,
        }
    }
}

/// `/economy` slash command model (`daily`, `coins`, `leaderboard`, `rank`).
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "economy",
    desc_localizations = "economy_desc_localizations",
    contexts = "guild"
)]
pub enum EconomyCommand {
    /// Claim your daily cosmic coin reward (48h rolling streak grace window)
    #[command(name = "daily")]
    Daily(EconomyDailyCommand),
    /// Check your or another member's coin balance, XP, and level
    #[command(name = "coins")]
    Coins(EconomyCoinsCommand),
    /// Browse the paginated server leaderboard
    #[command(name = "leaderboard")]
    Leaderboard(EconomyLeaderboardCommand),
    /// Render your or another member's animated Rank card
    #[command(name = "rank")]
    Rank(EconomyRankCommand),
}

/// `/economy daily` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "daily", desc = "Claim your daily cosmic coin reward")]
pub struct EconomyDailyCommand {}

/// `/economy coins` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "coins", desc = "Inspect coin balance, XP, level, and streak")]
pub struct EconomyCoinsCommand {
    /// Member to inspect (defaults to yourself)
    pub member: Option<ResolvedUser>,
}

/// `/economy leaderboard` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "leaderboard",
    desc = "View the paginated server XP or Coins leaderboard"
)]
pub struct EconomyLeaderboardCommand {
    /// Ranking metric (XP or Coins, defaults to XP)
    pub sort: Option<LeaderboardSortChoice>,
    /// 1-based page number (defaults to 1)
    #[command(min_value = 1, max_value = 100)]
    pub page: Option<i64>,
}

/// `/economy rank` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "rank", desc = "Render a member's XP rank card")]
pub struct EconomyRankCommand {
    /// Member to inspect (defaults to yourself)
    pub member: Option<ResolvedUser>,
}

/// Builds the `/economy` Twilight [`Command`] definition for startup registration.
#[must_use]
pub fn create_command() -> Command {
    EconomyCommand::create_command().into()
}

/// Constructs an [`EconomyService`] wired to [`BotDependencies`].
///
/// # Errors
///
/// Returns [`DiscordError::InvalidConfig`] when `deps.economy_repo` is not attached.
pub fn build_economy_service(deps: &BotDependencies) -> Result<EconomyService, DiscordError> {
    let economy_repo = deps.economy_repo.as_ref().ok_or_else(|| {
        DiscordError::InvalidConfig("economy repository port is not configured".to_owned())
    })?;
    let mut service = EconomyService::new(
        Arc::clone(&deps.guild_configs),
        Arc::clone(economy_repo),
        deps.caches.clone(),
        Arc::clone(&deps.translator),
    )
    .with_renderer(Arc::clone(&deps.renderer));

    if let Some(gateway) = &deps.gateway {
        service = service.with_gateway(Arc::clone(gateway));
    }
    if let Some(audit) = &deps.audit_repo {
        service = service.with_audit_repo(Arc::clone(audit));
    }
    Ok(service)
}

/// Formats a Components V2 leaderboard pagination `custom_id` (`v2:economy:lb:<sort>:<page>`).
#[must_use]
pub fn format_leaderboard_custom_id(sort: LeaderboardSort, page: u32) -> String {
    let sort_slug = match sort {
        LeaderboardSort::Xp => "xp",
        LeaderboardSort::Coins => "coins",
    };
    format!("{CID_ECONOMY_LB_PREFIX}{sort_slug}:{page}")
}

/// Parses a `v2:economy:lb:<sort>:<page>` component `custom_id`.
#[must_use]
pub fn parse_leaderboard_custom_id(custom_id: &str) -> Option<(LeaderboardSort, u32)> {
    let suffix = custom_id.strip_prefix(CID_ECONOMY_LB_PREFIX)?;
    let (sort_raw, page_raw) = suffix.split_once(':')?;
    let sort = match sort_raw {
        "xp" => LeaderboardSort::Xp,
        "coins" => LeaderboardSort::Coins,
        _ => return None,
    };
    let page = page_raw.parse::<u32>().ok()?;
    Some((sort, page))
}

/// Executes `/economy daily|coins|leaderboard|rank` and returns a validated Components V2 response.
///
/// # Errors
///
/// Returns [`DiscordError`] on guild-missing context, parsing failure, or service errors.
pub async fn handle_interaction(
    interaction: &Interaction,
    data: &CommandData,
    cache: &DefaultInMemoryCache,
    deps: &BotDependencies,
) -> Result<InteractionResponse, DiscordError> {
    let tw_guild_id = interaction.guild_id.ok_or(DiscordError::GuildOnly)?;
    let guild_id = GuildId::new(tw_guild_id.get())?;
    let parsed = EconomyCommand::from_interaction(CommandInputData::from(data.clone()))
        .map_err(|err| DiscordError::ParseCommand(err.to_string()))?;

    let service = build_economy_service(deps)?;

    match parsed {
        EconomyCommand::Daily(_) => {
            let user = interaction.author().ok_or(DiscordError::MissingMember)?;
            let user_id = UserId::new(user.id.get())?;
            let outcome = service.claim_daily(guild_id, user_id).await?;
            build_daily_response(&outcome, &deps.translator)
        }
        EconomyCommand::Coins(sub) => {
            let (target_id, display_name) =
                resolve_target_member(interaction, sub.member.as_ref(), cache, tw_guild_id)?;
            let profile = service.get_balance(guild_id, target_id).await?;
            build_coins_response(&profile, &display_name, &deps.translator)
        }
        EconomyCommand::Leaderboard(sub) => {
            let sort = sub.sort.map_or(LeaderboardSort::Xp, Into::into);
            let page = sub.page.map_or(Ok(1_u32), |p| {
                u32::try_from(p)
                    .map_err(|_| DiscordError::Validation("invalid leaderboard page".to_owned()))
            })?;
            let page_data = service.get_leaderboard(guild_id, sort, page).await?;
            let components =
                build_leaderboard_components(&page_data, cache, tw_guild_id, &deps.translator)?;
            v2_channel_response(components, false)
        }
        EconomyCommand::Rank(sub) => {
            let (target_id, display_name) =
                resolve_target_member(interaction, sub.member.as_ref(), cache, tw_guild_id)?;
            let profile = service
                .get_rank_profile_and_card(guild_id, target_id, &display_name)
                .await?;
            build_rank_response(&profile, &deps.translator)
        }
    }
}

/// Handles `v2:economy:lb:<sort>:<page>` leaderboard pagination button clicks.
///
/// # Errors
///
/// Returns [`DiscordError`] on invalid guild context, malformed button ID, or query failure.
pub async fn handle_component(
    interaction: &Interaction,
    data: &MessageComponentInteractionData,
    cache: &DefaultInMemoryCache,
    deps: &BotDependencies,
) -> Result<InteractionResponse, DiscordError> {
    let tw_guild_id = interaction.guild_id.ok_or(DiscordError::GuildOnly)?;
    let guild_id = GuildId::new(tw_guild_id.get())?;
    let (sort, raw_page) = parse_leaderboard_custom_id(&data.custom_id).ok_or_else(|| {
        DiscordError::Validation(format!(
            "invalid economy leaderboard button id `{}`",
            data.custom_id
        ))
    })?;
    let page = raw_page.max(1);
    let service = build_economy_service(deps)?;
    let page_data = service.get_leaderboard(guild_id, sort, page).await?;
    let components =
        build_leaderboard_components(&page_data, cache, tw_guild_id, &deps.translator)?;
    v2_update_response(components)
}

/// Processes a guild `MESSAGE_CREATE` event through [`EconomyService::award_message_xp`].
/// Returns `Ok(None)` cleanly for DMs or when `deps.economy_repo` is not configured.
///
/// # Errors
///
/// Returns [`DiscordError`] on invalid snowflake IDs or persistence failures.
pub async fn handle_message_xp(
    message: &Message,
    cache: &DefaultInMemoryCache,
    deps: &BotDependencies,
) -> Result<Option<MessageXpOutcome>, DiscordError> {
    let Some(tw_guild_id) = message.guild_id else {
        return Ok(None);
    };
    if deps.economy_repo.is_none() {
        return Ok(None);
    }

    let guild_id = GuildId::new(tw_guild_id.get())?;
    let user_id = UserId::new(message.author.id.get())?;
    let channel_id = ChannelId::new(message.channel_id.get())?;

    let mut role_ids = Vec::new();
    if let Some(member) = message.member.as_ref() {
        for rid in &member.roles {
            if let Ok(role_id) = RoleId::new(rid.get()) {
                role_ids.push(role_id);
            }
        }
    } else if let Some(cached_member) = cache.member(tw_guild_id, message.author.id) {
        for rid in cached_member.roles() {
            if let Ok(role_id) = RoleId::new(rid.get()) {
                role_ids.push(role_id);
            }
        }
    }

    let service = build_economy_service(deps)?;
    let outcome = service
        .award_message_xp(
            guild_id,
            user_id,
            channel_id,
            &message.content,
            message.author.bot,
            &role_ids,
        )
        .await?;
    Ok(Some(outcome))
}

fn build_daily_response(
    outcome: &DailyClaimOutcome,
    translator: &Translator,
) -> Result<InteractionResponse, DiscordError> {
    let loc = outcome.locale;
    match outcome.result {
        DailyClaimResult::Claimed {
            coins_awarded,
            new_balance,
            streak,
            bonus_percent,
            ..
        } => {
            let mut args = FluentArgs::new();
            args.set("coins", coins_awarded);
            args.set("streak", streak);
            args.set("bonus", bonus_percent);
            args.set("balance", new_balance);
            let msg = tr(
                translator,
                loc,
                "economy-daily-claimed",
                Some(&args),
                &format!("Daily claimed: +{coins_awarded} coins (streak {streak})."),
            );
            let container = ContainerBuilder::new()
                .accent_color(Some(NEBULOSA_SUCCESS_ACCENT_COLOR))
                .component(TextDisplayBuilder::new(truncate_chars(&msg, 2_000)).build())
                .build();
            v2_channel_response(vec![Component::Container(container)], false)
        }
        DailyClaimResult::Cooldown { retry_after_ms, .. } => {
            let duration = format_cooldown_duration(retry_after_ms);
            let mut args = FluentArgs::new();
            args.set("duration", duration.as_str());
            let msg = tr(
                translator,
                loc,
                "economy-daily-cooldown",
                Some(&args),
                &format!("Daily cooldown active. Retry in {duration}."),
            );
            let container = ContainerBuilder::new()
                .accent_color(Some(NEBULOSA_WARN_ACCENT_COLOR))
                .component(TextDisplayBuilder::new(truncate_chars(&msg, 2_000)).build())
                .build();
            v2_channel_response(vec![Component::Container(container)], true)
        }
    }
}

fn build_coins_response(
    profile: &BalanceProfile,
    display_name: &str,
    translator: &Translator,
) -> Result<InteractionResponse, DiscordError> {
    let mut args = FluentArgs::new();
    args.set("user", display_name);
    args.set("coins", profile.coins);
    args.set("level", profile.level);
    args.set("xp", profile.xp);
    let summary = tr(
        translator,
        profile.locale,
        "economy-balance",
        Some(&args),
        &format!(
            "{display_name}: {} coins, level {} ({} XP).",
            profile.coins, profile.level, profile.xp
        ),
    );
    let streak_line = format!("🔥 Streak: **{}**", profile.daily_streak);
    let container = ContainerBuilder::new()
        .accent_color(Some(NEBULOSA_ACCENT_COLOR))
        .component(TextDisplayBuilder::new(truncate_chars(&summary, 2_000)).build())
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        )
        .component(TextDisplayBuilder::new(streak_line).build())
        .build();
    v2_channel_response(vec![Component::Container(container)], false)
}

fn build_rank_response(
    profile: &RankProfile,
    translator: &Translator,
) -> Result<InteractionResponse, DiscordError> {
    let summary = if let Some(rank) = profile.rank {
        let mut args = FluentArgs::new();
        args.set("user", profile.display_name.as_str());
        args.set("rank", rank);
        args.set("level", profile.level);
        args.set("xp", profile.xp);
        args.set("coins", profile.coins);
        tr(
            translator,
            profile.locale,
            "economy-rank-card",
            Some(&args),
            &format!(
                "Rank #{rank} for {} · Level {} · {} XP · {} coins",
                profile.display_name, profile.level, profile.xp, profile.coins
            ),
        )
    } else {
        let mut args = FluentArgs::new();
        args.set("user", profile.display_name.as_str());
        tr(
            translator,
            profile.locale,
            "economy-rank-unranked",
            Some(&args),
            &format!("{} has no XP recorded yet.", profile.display_name),
        )
    };

    if let Some(card) = profile.rendered_card.as_ref() {
        let filename = match card.format {
            CardFormat::AnimatedWebp => "rank.webp",
            CardFormat::Png => "rank.png",
        };
        let components = build_v2_card_attachment_components(
            None,
            &summary,
            filename,
            Some(&format!("Rank card for {}", profile.display_name)),
            NEBULOSA_ACCENT_COLOR,
        )?;
        let attachment = Attachment::from_bytes(filename.to_owned(), card.bytes.clone(), 1);
        return Ok(ChannelMessageBuilder::new()
            .flags(MessageFlags::IS_COMPONENTS_V2)
            .components(components)
            .attachments([attachment])
            .build());
    }

    let progress_line = format!("⚡ Progress: **{:.1}%**", profile.progress_percent);
    let container = ContainerBuilder::new()
        .accent_color(Some(NEBULOSA_ACCENT_COLOR))
        .component(TextDisplayBuilder::new(truncate_chars(&summary, 2_000)).build())
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        )
        .component(TextDisplayBuilder::new(progress_line).build())
        .build();
    v2_channel_response(vec![Component::Container(container)], false)
}

fn build_leaderboard_components(
    page_data: &LeaderboardPage,
    cache: &DefaultInMemoryCache,
    tw_guild_id: Id<GuildMarker>,
    translator: &Translator,
) -> Result<Vec<Component>, DiscordError> {
    let sort_label = match page_data.sort {
        LeaderboardSort::Xp => "XP",
        LeaderboardSort::Coins => "Coins",
    };
    let mut args = FluentArgs::new();
    args.set("sort", sort_label);
    args.set("page", page_data.page);
    let title = tr(
        translator,
        page_data.locale,
        "economy-leaderboard-title",
        Some(&args),
        &format!("Leaderboard ({sort_label}) · Page {}", page_data.page),
    );

    let mut body = String::new();
    if page_data.entries.is_empty() {
        body.push('—');
    } else {
        for entry in &page_data.entries {
            let rank_badge = entry
                .rank
                .map_or_else(|| "—".to_owned(), |r| format!("#{r}"));
            let display_name = resolve_cached_username(cache, tw_guild_id, entry.user_id);
            let _ = writeln!(
                body,
                "**{rank_badge}** · {display_name} (`<@{}>`) — **{}** · Lv.{}",
                entry.user_id.get(),
                entry.score,
                entry.level
            );
        }
    }

    let prev_page = page_data.page.saturating_sub(1);
    let next_page = page_data.page.saturating_add(1);
    let other_sort = match page_data.sort {
        LeaderboardSort::Xp => LeaderboardSort::Coins,
        LeaderboardSort::Coins => LeaderboardSort::Xp,
    };
    let other_label = match other_sort {
        LeaderboardSort::Xp => "XP",
        LeaderboardSort::Coins => "Coins",
    };

    let controls = ActionRowBuilder::new()
        .component(
            ButtonBuilder::new(ButtonStyle::Secondary)
                .custom_id(format_leaderboard_custom_id(page_data.sort, prev_page))
                .label("◀")
                .disabled(page_data.page <= 1)
                .build(),
        )
        .component(
            ButtonBuilder::new(ButtonStyle::Primary)
                .custom_id(format_leaderboard_custom_id(other_sort, 1))
                .label(other_label)
                .build(),
        )
        .component(
            ButtonBuilder::new(ButtonStyle::Secondary)
                .custom_id(format_leaderboard_custom_id(page_data.sort, next_page))
                .label("▶")
                .disabled(!page_data.has_next)
                .build(),
        )
        .build();

    let container = ContainerBuilder::new()
        .accent_color(Some(NEBULOSA_ACCENT_COLOR))
        .component(TextDisplayBuilder::new(truncate_chars(&format!("## {title}"), 2_000)).build())
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        )
        .component(TextDisplayBuilder::new(truncate_chars(body.trim_end(), 2_000)).build())
        .component(controls)
        .build();

    let components = vec![Component::Container(container)];
    validate_v2_components(&components)?;
    Ok(components)
}

fn resolve_target_member(
    interaction: &Interaction,
    resolved_target: Option<&ResolvedUser>,
    cache: &DefaultInMemoryCache,
    guild_id: Id<GuildMarker>,
) -> Result<(UserId, String), DiscordError> {
    if let Some(resolved) = resolved_target {
        let user_id = UserId::new(resolved.resolved.id.get())?;
        let cached_nick = cache
            .member(guild_id, resolved.resolved.id)
            .and_then(|m| m.nick().map(str::to_owned));
        let nick = resolved
            .member
            .as_ref()
            .and_then(|m| m.nick.as_deref())
            .or(cached_nick.as_deref());
        let name = resolve_user_display_name(&resolved.resolved, nick);
        return Ok((user_id, name));
    }

    let user = interaction.author().ok_or(DiscordError::MissingMember)?;
    let user_id = UserId::new(user.id.get())?;
    let nick = interaction.member.as_ref().and_then(|m| m.nick.as_deref());
    let name = resolve_user_display_name(user, nick);
    Ok((user_id, name))
}

fn resolve_user_display_name(user: &User, nick: Option<&str>) -> String {
    let raw = nick
        .filter(|n| !n.trim().is_empty())
        .or_else(|| user.global_name.as_deref().filter(|g| !g.trim().is_empty()))
        .unwrap_or(&user.name);
    truncate_chars(raw.trim(), 64)
}

fn resolve_cached_username(
    cache: &DefaultInMemoryCache,
    guild_id: Id<GuildMarker>,
    user_id: UserId,
) -> String {
    let tw_user = Id::new(user_id.get());
    if let Some(member) = cache.member(guild_id, tw_user)
        && let Some(nick) = member.nick()
        && !nick.trim().is_empty()
    {
        return truncate_chars(nick.trim(), 32);
    }
    if let Some(user) = cache.user(tw_user) {
        return truncate_chars(
            user.global_name
                .as_deref()
                .filter(|g| !g.trim().is_empty())
                .unwrap_or(&user.name),
            32,
        );
    }
    format!("User {}", user_id.get())
}

fn format_cooldown_duration(retry_after_ms: i64) -> String {
    let total_secs = u64::try_from(retry_after_ms.max(0))
        .unwrap_or(0)
        .div_ceil(1_000);
    let hours = total_secs / 3_600;
    let mins = (total_secs % 3_600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}h {mins}m")
    } else if mins > 0 {
        format!("{mins}m {secs}s")
    } else {
        format!("{secs}s")
    }
}

#[allow(dead_code)]
fn _channel_hint(interaction: &Interaction) -> Option<ChannelId> {
    interaction_channel_id(interaction).and_then(|id| ChannelId::new(id.get()).ok())
}
