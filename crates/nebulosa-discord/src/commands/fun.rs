//! Fun commands `/fun` (`dice`, `banana`, `8ball`) (Phase 7).

use std::fmt::Write as _;
use std::sync::Arc;

use nebulosa_app::economy_fun::{BananaOutcome, DiceRollOutcome, EightBallOutcome, FunService};
use nebulosa_app::{CardFormat, FluentArgs, Translator};
use nebulosa_domain::{GuildId, Locale};
use twilight_cache_inmemory::DefaultInMemoryCache;
use twilight_interactions::command::{
    CommandInputData, CommandModel, CreateCommand, DescLocalizations, ResolvedUser,
};
use twilight_model::application::command::Command;
use twilight_model::application::interaction::Interaction;
use twilight_model::application::interaction::application_command::CommandData;
use twilight_model::channel::message::component::SeparatorSpacingSize;
use twilight_model::channel::message::{Component, MessageFlags};
use twilight_model::http::attachment::Attachment;
use twilight_model::http::interaction::InteractionResponse;
use twilight_model::id::Id;
use twilight_model::id::marker::GuildMarker;
use twilight_model::user::User;
use twilight_util::builder::interaction_response::ChannelMessageBuilder;
use twilight_util::builder::message::{ContainerBuilder, SeparatorBuilder, TextDisplayBuilder};

use crate::commands::setup::tr;
use crate::components::{
    NEBULOSA_ACCENT_COLOR, build_v2_card_attachment_components, no_allowed_mentions,
    truncate_chars, v2_channel_response,
};
use crate::{BotDependencies, DiscordError};

const DORADA_ACCENT_COLOR: u32 = 0x00FD_E047;

fn fun_desc_localizations() -> DescLocalizations {
    DescLocalizations::new(
        "Play cosmic mini-games: roll dice, summon a stellar banana, or ask the 8-ball",
        [
            (
                "es-ES",
                "Minijuegos cósmicos: tira dados, invoca una banana estelar o consulta la bola 8",
            ),
            (
                "es-419",
                "Minijuegos cósmicos: tira dados, invoca una banana estelar o consulta la bola 8",
            ),
            (
                "ja",
                "宇宙ミニゲーム：サイコロ、ステラーバナナ、8ボールを楽しめます",
            ),
            ("zh-CN", "趣味小游戏：掷骰子、召唤星际香蕉或向宇宙8号球占卜"),
        ],
    )
}

/// `/fun` slash command model (`dice`, `banana`, `8ball`).
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "fun",
    desc_localizations = "fun_desc_localizations",
    contexts = "guild"
)]
pub enum FunCommand {
    /// Roll one or more polyhedral dice
    #[command(name = "dice")]
    Dice(FunDiceCommand),
    /// Summon a stellar banana (99% normal pool, 1% Golden Banana)
    #[command(name = "banana")]
    Banana(Box<FunBananaCommand>),
    /// Ask the cosmic 8-ball a question
    #[command(name = "8ball")]
    EightBall(FunEightBallCommand),
}

/// `/fun dice` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "dice", desc = "Roll one or more polyhedral dice")]
pub struct FunDiceCommand {
    /// Number of sides per die (2-10000, defaults to 6)
    #[command(min_value = 2, max_value = 10_000)]
    pub sides: Option<i64>,
    /// Number of dice to roll (1-25, defaults to 1)
    #[command(min_value = 1, max_value = 25)]
    pub count: Option<i64>,
}

/// `/fun banana` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "banana",
    desc = "Summon a stellar banana with animated visual card"
)]
pub struct FunBananaCommand {
    /// Optional member whose display name appears on the banana card
    pub member: Option<ResolvedUser>,
}

/// `/fun 8ball` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "8ball", desc = "Ask the cosmic 8-ball a yes/no question")]
pub struct FunEightBallCommand {
    /// Question to ask the cosmic oracle
    #[command(min_length = 1, max_length = 300)]
    pub question: String,
}

/// Builds the `/fun` Twilight [`Command`] definition for startup registration.
#[must_use]
pub fn create_command() -> Command {
    FunCommand::create_command().into()
}

/// Constructs a [`FunService`] wired to [`BotDependencies`].
#[must_use]
pub fn build_fun_service(deps: &BotDependencies) -> FunService {
    FunService::new(
        Arc::clone(&deps.guild_configs),
        Arc::clone(&deps.translator),
    )
    .with_renderer(Arc::clone(&deps.renderer))
}

/// Executes `/fun dice|banana|8ball` and returns a validated Components V2 response.
///
/// # Errors
///
/// Returns [`DiscordError`] on missing guild context, invalid arguments, or rendering failures.
pub async fn handle_interaction(
    interaction: &Interaction,
    data: &CommandData,
    cache: &DefaultInMemoryCache,
    deps: &BotDependencies,
) -> Result<InteractionResponse, DiscordError> {
    let tw_guild_id = interaction.guild_id.ok_or(DiscordError::GuildOnly)?;
    let guild_id = GuildId::new(tw_guild_id.get())?;
    let parsed = FunCommand::from_interaction(CommandInputData::from(data.clone()))
        .map_err(|err| DiscordError::ParseCommand(err.to_string()))?;

    let service = build_fun_service(deps);

    match parsed {
        FunCommand::Dice(sub) => {
            let sides = sub.sides.map_or(Ok(6_u32), |v| {
                u32::try_from(v)
                    .map_err(|_| DiscordError::Validation("invalid dice sides".to_owned()))
            })?;
            let count = sub.count.map_or(Ok(1_u32), |v| {
                u32::try_from(v)
                    .map_err(|_| DiscordError::Validation("invalid dice count".to_owned()))
            })?;
            let locale = deps.guild_configs.get_locale(guild_id).await?;
            let outcome = service.roll_dice(sides, count)?;
            build_dice_response(&outcome, locale, &deps.translator)
        }
        FunCommand::Banana(sub) => {
            let username =
                resolve_banana_target(interaction, sub.member.as_ref(), cache, tw_guild_id)?;
            let outcome = service.roll_banana(guild_id, &username).await?;
            build_banana_response(&outcome)
        }
        FunCommand::EightBall(sub) => {
            let outcome = service.ask_8ball(guild_id, &sub.question).await?;
            build_8ball_response(&outcome)
        }
    }
}

fn build_dice_response(
    outcome: &DiceRollOutcome,
    locale: Locale,
    translator: &Translator,
) -> Result<InteractionResponse, DiscordError> {
    let result_text = if outcome.rolls.len() == 1 {
        outcome.total.to_string()
    } else {
        let mut parts = String::new();
        for (idx, val) in outcome.rolls.iter().enumerate() {
            if idx > 0 {
                parts.push_str(" + ");
            }
            let _ = write!(parts, "{val}");
        }
        format!("{parts} = {}", outcome.total)
    };

    let mut args = FluentArgs::new();
    args.set("sides", outcome.sides);
    args.set("result", result_text.as_str());
    let summary = tr(
        translator,
        locale,
        "fun-dice-rolled",
        Some(&args),
        &format!("Rolled {}d{}: {result_text}", outcome.count, outcome.sides),
    );

    let container = ContainerBuilder::new()
        .accent_color(Some(NEBULOSA_ACCENT_COLOR))
        .component(TextDisplayBuilder::new(truncate_chars(&summary, 2_000)).build())
        .build();
    v2_channel_response(vec![Component::Container(container)], false)
}

fn build_banana_response(outcome: &BananaOutcome) -> Result<InteractionResponse, DiscordError> {
    let accent = if outcome.roll.variant.is_dorada() {
        DORADA_ACCENT_COLOR
    } else {
        NEBULOSA_ACCENT_COLOR
    };

    if let Some(card) = outcome.rendered_card.as_ref() {
        let filename = match card.format {
            CardFormat::AnimatedWebp => "banana.webp",
            CardFormat::Png => "banana.png",
        };
        let components = build_v2_card_attachment_components(
            None,
            &outcome.message,
            filename,
            Some(outcome.roll.variant.asset_filename()),
            accent,
        )?;
        let attachment = Attachment::from_bytes(filename.to_owned(), card.bytes.clone(), 1);
        return Ok(ChannelMessageBuilder::new()
            .flags(MessageFlags::IS_COMPONENTS_V2)
            .allowed_mentions(no_allowed_mentions())
            .components(components)
            .attachments([attachment])
            .build());
    }

    let badge = format!(
        "🍌 **{} cm** · `{}`",
        outcome.roll.length_cm,
        outcome.roll.variant.asset_filename()
    );
    let container = ContainerBuilder::new()
        .accent_color(Some(accent))
        .component(TextDisplayBuilder::new(truncate_chars(&outcome.message, 2_000)).build())
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        )
        .component(TextDisplayBuilder::new(badge).build())
        .build();
    v2_channel_response(vec![Component::Container(container)], false)
}

/// Escapes Discord Markdown metacharacters, collapses newlines/control characters,
/// and neutralizes mention triggers (`@everyone`, `@here`, `<@user>`, `<@&role>`).
#[must_use]
pub fn escape_markdown_and_mentions(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    let mut prev_space = false;
    for ch in input.chars() {
        if matches!(ch, '\r' | '\n' | '\t') || ch.is_control() {
            if !out.is_empty() && !prev_space {
                out.push(' ');
                prev_space = true;
            }
            continue;
        }
        prev_space = false;
        match ch {
            '@' => {
                out.push('@');
                out.push('\u{200B}');
            }
            '\\' | '`' | '*' | '_' | '~' | '|' | '>' | '<' | '[' | ']' | '(' | ')' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    out.trim().to_owned()
}

fn build_8ball_response(outcome: &EightBallOutcome) -> Result<InteractionResponse, DiscordError> {
    let clipped = truncate_chars(&outcome.question, 400);
    let safe_question = escape_markdown_and_mentions(&clipped);
    let prompt_quote = format!("> {}", truncate_chars(&safe_question, 1_900));
    let container = ContainerBuilder::new()
        .accent_color(Some(NEBULOSA_ACCENT_COLOR))
        .component(TextDisplayBuilder::new(prompt_quote).build())
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        )
        .component(
            TextDisplayBuilder::new(truncate_chars(&outcome.formatted_message, 2_000)).build(),
        )
        .build();
    v2_channel_response(vec![Component::Container(container)], false)
}

fn resolve_banana_target(
    interaction: &Interaction,
    resolved_target: Option<&ResolvedUser>,
    cache: &DefaultInMemoryCache,
    guild_id: Id<GuildMarker>,
) -> Result<String, DiscordError> {
    if let Some(resolved) = resolved_target {
        let cached_nick = cache
            .member(guild_id, resolved.resolved.id)
            .and_then(|m| m.nick().map(str::to_owned));
        let nick = resolved
            .member
            .as_ref()
            .and_then(|m| m.nick.as_deref())
            .or(cached_nick.as_deref());
        return Ok(resolve_display_name(&resolved.resolved, nick));
    }

    let user = interaction.author().ok_or(DiscordError::MissingMember)?;
    let nick = interaction.member.as_ref().and_then(|m| m.nick.as_deref());
    Ok(resolve_display_name(user, nick))
}

fn resolve_display_name(user: &User, nick: Option<&str>) -> String {
    let raw = nick
        .filter(|n| !n.trim().is_empty())
        .or_else(|| user.global_name.as_deref().filter(|g| !g.trim().is_empty()))
        .unwrap_or(&user.name);
    truncate_chars(raw.trim(), 64)
}
