//! `/info` (`server` / `user` / `bot`) polished Components V2 cards.

use std::fmt::Write as _;

use nebulosa_app::FluentArgs;
use nebulosa_domain::{GuildId, Locale};
use twilight_cache_inmemory::DefaultInMemoryCache;
use twilight_interactions::command::{
    CommandInputData, CommandModel, CreateCommand, DescLocalizations, ResolvedUser,
};
use twilight_model::application::interaction::Interaction;
use twilight_model::application::interaction::application_command::CommandData;
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::SeparatorSpacingSize;
use twilight_model::http::interaction::InteractionResponse;
use twilight_model::id::Id;
use twilight_model::id::marker::{GuildMarker, UserMarker};
use twilight_model::user::{CurrentUser, User};
use twilight_model::util::ImageHash;
use twilight_util::builder::message::{ContainerBuilder, SeparatorBuilder, TextDisplayBuilder};

use crate::commands::registered_commands;
use crate::commands::setup::{resolve_guild_name, tr};
use crate::components::{
    NEBULOSA_ACCENT_COLOR, build_header_with_optional_thumbnail, truncate_chars,
    v2_channel_response,
};
use crate::{BotDependencies, DiscordError};

const DISCORD_EPOCH_MS: u64 = 1_420_070_400_000;

fn info_desc_localizations() -> DescLocalizations {
    DescLocalizations::new(
        "Inspect server, user, or bot telemetry cards",
        [
            (
                "es-ES",
                "Muestra tarjetas de información del servidor, usuario o bot",
            ),
            (
                "es-419",
                "Muestra tarjetas de información del servidor, usuario o bot",
            ),
            (
                "ja",
                "サーバー、メンバー、またはBotの稼働情報カードを表示します",
            ),
            ("zh-CN", "查看服务器、成员或机器人的信息卡片"),
        ],
    )
}

/// `/info` slash command with `server`, `user`, and `bot` subcommands.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "info",
    desc_localizations = "info_desc_localizations",
    contexts = "guild"
)]
pub enum InfoCommand {
    /// Inspect server overview, active locale, boosts, and counts
    #[command(name = "server")]
    Server(InfoServerCommand),
    /// Inspect a server member profile and hierarchy
    #[command(name = "user")]
    User(Box<InfoUserCommand>),
    /// Inspect Nebulosa bot runtime, storage, and renderer telemetry
    #[command(name = "bot")]
    Bot(InfoBotCommand),
}

/// `/info server` subcommand.
#[derive(Debug, Clone, Copy, CommandModel, CreateCommand)]
#[command(
    name = "server",
    desc = "Inspect current server details and Nebulosa configuration"
)]
pub struct InfoServerCommand;

/// `/info user` subcommand.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "user", desc = "Inspect a server member profile")]
pub struct InfoUserCommand {
    /// Member to inspect (defaults to yourself)
    pub user: Option<ResolvedUser>,
}

/// `/info bot` subcommand.
#[derive(Debug, Clone, Copy, CommandModel, CreateCommand)]
#[command(name = "bot", desc = "Inspect Nebulosa bot telemetry")]
pub struct InfoBotCommand;

/// Executes `/info server|user|bot` and returns a validated Components V2 card.
///
/// # Errors
///
/// Returns [`DiscordError`] on parse or guild-resolution failures.
pub async fn handle_command(
    interaction: &Interaction,
    data: &CommandData,
    cache: &DefaultInMemoryCache,
    deps: &BotDependencies,
    default_locale: Locale,
    shard_count: u32,
) -> Result<InteractionResponse, DiscordError> {
    let parsed = InfoCommand::from_interaction(CommandInputData::from(data.clone()))
        .map_err(|err| DiscordError::ParseCommand(err.to_string()))?;

    let locale = if let Some(tw_gid) = interaction.guild_id {
        let gid = GuildId::new(tw_gid.get())?;
        deps.guild_configs
            .get_locale(gid)
            .await
            .unwrap_or(default_locale)
    } else {
        default_locale
    };

    let components = match parsed {
        InfoCommand::Server(_) => build_server_card(interaction, cache, locale, deps)?,
        InfoCommand::User(cmd) => build_user_card(interaction, &cmd, cache, locale, deps)?,
        InfoCommand::Bot(_) => build_bot_card(interaction, cache, locale, deps, shard_count),
    };

    v2_channel_response(components, false)
}

fn build_server_card(
    interaction: &Interaction,
    cache: &DefaultInMemoryCache,
    locale: Locale,
    deps: &BotDependencies,
) -> Result<Vec<Component>, DiscordError> {
    let tw_guild_id = interaction.guild_id.ok_or(DiscordError::GuildOnly)?;
    let guild_name = resolve_guild_name(cache, tw_guild_id);
    let cached_guild = cache.guild(tw_guild_id);

    let icon_url = cached_guild
        .as_ref()
        .and_then(|g| g.icon().map(|hash| guild_icon_url(tw_guild_id, hash)));

    let mut title_args = FluentArgs::new();
    title_args.set("guild", guild_name.as_str());
    let title = tr(
        &deps.translator,
        locale,
        "info-server-title",
        Some(&title_args),
        &format!("Server Overview · {guild_name}"),
    );

    let body = format_server_body(tw_guild_id, cached_guild.as_deref(), cache, locale, deps);
    Ok(build_info_container(
        &title,
        &body,
        icon_url,
        Some(guild_name),
    ))
}

fn format_server_body(
    tw_guild_id: Id<GuildMarker>,
    cached_guild: Option<&twilight_cache_inmemory::model::CachedGuild>,
    cache: &DefaultInMemoryCache,
    locale: Locale,
    deps: &BotDependencies,
) -> String {
    let owner_display =
        cached_guild.map_or_else(|| "—".to_owned(), |g| format!("<@{}>", g.owner_id().get()));
    let member_count = cached_guild
        .and_then(|g| {
            g.member_count()
                .or_else(|| cache.guild_members(tw_guild_id).map(|m| m.len() as u64))
        })
        .map_or_else(|| "—".to_owned(), |c| c.to_string());
    let boosts = cached_guild
        .and_then(twilight_cache_inmemory::model::CachedGuild::premium_subscription_count)
        .unwrap_or(0);
    let role_count = cache.guild_roles(tw_guild_id).map_or(0, |r| r.len());
    let channel_count = cache.guild_channels(tw_guild_id).map_or(0, |c| c.len());

    let mut body = String::new();
    let _ = writeln!(
        body,
        "• **{}:** `{}`",
        tr(&deps.translator, locale, "info-field-id", None, "ID"),
        tw_guild_id.get()
    );
    let _ = writeln!(
        body,
        "• **{}:** {owner_display}",
        tr(&deps.translator, locale, "info-field-owner", None, "Owner"),
    );
    let _ = writeln!(
        body,
        "• **{}:** {member_count}",
        tr(
            &deps.translator,
            locale,
            "info-field-members",
            None,
            "Members"
        ),
    );
    let _ = writeln!(
        body,
        "• **{}:** `{}`",
        tr(
            &deps.translator,
            locale,
            "info-field-locale",
            None,
            "Bot Locale"
        ),
        locale.as_tag()
    );
    let _ = writeln!(
        body,
        "• **{}:** {boosts} | **{}:** {role_count} | **{}:** {channel_count}",
        tr(
            &deps.translator,
            locale,
            "info-field-boosts",
            None,
            "Boosts"
        ),
        tr(&deps.translator, locale, "info-field-roles", None, "Roles"),
        tr(
            &deps.translator,
            locale,
            "info-field-channels",
            None,
            "Channels"
        ),
    );
    let _ = write!(
        body,
        "• **{}:** <t:{}:R>",
        tr(
            &deps.translator,
            locale,
            "info-field-created",
            None,
            "Created"
        ),
        snowflake_unix_secs(tw_guild_id.get())
    );
    body
}

fn build_user_card(
    interaction: &Interaction,
    cmd: &InfoUserCommand,
    cache: &DefaultInMemoryCache,
    locale: Locale,
    deps: &BotDependencies,
) -> Result<Vec<Component>, DiscordError> {
    let target_user: &User = cmd
        .user
        .as_ref()
        .map(|resolved| &resolved.resolved)
        .or_else(|| interaction.author())
        .ok_or(DiscordError::MissingMember)?;

    let display_name = target_user
        .global_name
        .as_deref()
        .unwrap_or(&target_user.name);
    let avatar_url = user_avatar_url(target_user);
    let joined_ts = resolve_user_joined_at(interaction, cmd, cache, target_user.id);
    let highest_role = resolve_user_highest_role(interaction, cmd, cache, target_user.id);

    let mut title_args = FluentArgs::new();
    title_args.set("user", display_name);
    let title = tr(
        &deps.translator,
        locale,
        "info-user-title",
        Some(&title_args),
        &format!("Member Profile · {display_name}"),
    );

    let body = format_user_body(
        target_user,
        joined_ts,
        highest_role.as_deref(),
        locale,
        deps,
    );
    let header = build_header_with_optional_thumbnail(
        &format!("## {title}"),
        Some(avatar_url),
        Some(display_name.to_owned()),
    );
    let container = ContainerBuilder::new()
        .accent_color(Some(NEBULOSA_ACCENT_COLOR))
        .component(header)
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        )
        .component(TextDisplayBuilder::new(truncate_chars(&body, 2_000)).build())
        .build();
    Ok(vec![Component::Container(container)])
}

fn resolve_user_joined_at(
    interaction: &Interaction,
    cmd: &InfoUserCommand,
    cache: &DefaultInMemoryCache,
    user_id: Id<UserMarker>,
) -> Option<twilight_model::util::Timestamp> {
    cmd.user
        .as_ref()
        .and_then(|r| r.member.as_ref().and_then(|m| m.joined_at))
        .or_else(|| {
            if cmd.user.is_none() {
                interaction.member.as_ref().and_then(|m| m.joined_at)
            } else {
                None
            }
        })
        .or_else(|| {
            interaction
                .guild_id
                .and_then(|gid| cache.member(gid, user_id).and_then(|m| m.joined_at()))
        })
}

fn resolve_user_highest_role(
    interaction: &Interaction,
    cmd: &InfoUserCommand,
    cache: &DefaultInMemoryCache,
    user_id: Id<UserMarker>,
) -> Option<String> {
    interaction.guild_id.and_then(|gid| {
        let role_id = cache.member_highest_role(gid, user_id).or_else(|| {
            cmd.user
                .as_ref()
                .and_then(|r| r.member.as_ref())
                .and_then(|m| {
                    m.roles
                        .iter()
                        .filter_map(|rid| cache.role(*rid).map(|role| (role.position, *rid)))
                        .max_by_key(|(pos, _)| *pos)
                        .map(|(_, rid)| rid)
                })
        });
        role_id.map(|rid| format!("<@&{}>", rid.get()))
    })
}

fn format_user_body(
    target_user: &User,
    joined_ts: Option<twilight_model::util::Timestamp>,
    highest_role: Option<&str>,
    locale: Locale,
    deps: &BotDependencies,
) -> String {
    let bot_label = if target_user.bot {
        tr(&deps.translator, locale, "info-yes", None, "Yes")
    } else {
        tr(&deps.translator, locale, "info-no", None, "No")
    };

    let mut body = String::new();
    let _ = writeln!(
        body,
        "• **{}:** `{}` (`@{}`)",
        tr(&deps.translator, locale, "info-field-id", None, "ID"),
        target_user.id.get(),
        target_user.name
    );
    let _ = writeln!(
        body,
        "• **{}:** {} (Bot: {bot_label})",
        tr(
            &deps.translator,
            locale,
            "info-field-account-type",
            None,
            "Account Type",
        ),
        if target_user.bot {
            "🤖 App/Bot"
        } else {
            "👤 Member"
        }
    );
    let _ = writeln!(
        body,
        "• **{}:** <t:{}:R>",
        tr(
            &deps.translator,
            locale,
            "info-field-created",
            None,
            "Account Created",
        ),
        snowflake_unix_secs(target_user.id.get())
    );
    if let Some(joined) = joined_ts {
        let _ = writeln!(
            body,
            "• **{}:** <t:{}:R>",
            tr(
                &deps.translator,
                locale,
                "info-field-joined",
                None,
                "Joined Server",
            ),
            joined.as_secs()
        );
    }
    if let Some(role_mention) = highest_role {
        let _ = write!(
            body,
            "• **{}:** {role_mention}",
            tr(
                &deps.translator,
                locale,
                "info-field-highest-role",
                None,
                "Highest Role",
            ),
        );
    }
    body
}

fn build_bot_card(
    interaction: &Interaction,
    cache: &DefaultInMemoryCache,
    locale: Locale,
    deps: &BotDependencies,
    shard_count: u32,
) -> Vec<Component> {
    let current = cache.current_user();
    let bot_name = current
        .as_ref()
        .map_or("Nebulosa", |u| u.name.as_str())
        .to_owned();
    let bot_avatar = current.as_ref().map(current_user_avatar_url);
    let title = tr(
        &deps.translator,
        locale,
        "info-bot-title",
        None,
        "Nebulosa Telemetry",
    );
    let body = format_bot_body(&bot_name, interaction, cache, locale, deps, shard_count);
    build_info_container(&title, &body, bot_avatar, Some(bot_name))
}

fn format_bot_body(
    bot_name: &str,
    interaction: &Interaction,
    cache: &DefaultInMemoryCache,
    locale: Locale,
    deps: &BotDependencies,
    shard_count: u32,
) -> String {
    let cached_guilds = cache.stats().guilds();
    let command_count = registered_commands().len();
    let renderer_desc = if deps.renderer.supports_animated_webp() {
        tr(
            &deps.translator,
            locale,
            "doctor-renderer-webp",
            None,
            "Animated WebP",
        )
    } else {
        tr(
            &deps.translator,
            locale,
            "doctor-renderer-png",
            None,
            "Static PNG",
        )
    };

    let mut body = String::new();
    let _ = writeln!(
        body,
        "• **{}:** **{bot_name}** (`{}`)",
        tr(
            &deps.translator,
            locale,
            "info-field-bot-tag",
            None,
            "Bot Identity"
        ),
        interaction.application_id.get()
    );
    let _ = writeln!(
        body,
        "• **{}:** {} | **{}:** {cached_guilds}",
        tr(
            &deps.translator,
            locale,
            "info-field-shards",
            None,
            "Gateway Shards"
        ),
        shard_count.max(1),
        tr(
            &deps.translator,
            locale,
            "info-field-guilds",
            None,
            "Cached Guilds"
        ),
    );
    let _ = writeln!(
        body,
        "• **{}:** `{}`",
        tr(
            &deps.translator,
            locale,
            "info-field-storage",
            None,
            "Dual-DB Backend",
        ),
        deps.storage.backend_name()
    );
    let _ = writeln!(
        body,
        "• **{}:** {renderer_desc}",
        tr(
            &deps.translator,
            locale,
            "info-field-renderer",
            None,
            "Card Engine"
        ),
    );
    let _ = write!(
        body,
        "• **{}:** {command_count}",
        tr(
            &deps.translator,
            locale,
            "info-field-commands",
            None,
            "Slash Commands",
        ),
    );
    body
}

fn build_info_container(
    title: &str,
    body: &str,
    thumbnail_url: Option<String>,
    thumbnail_description: Option<String>,
) -> Vec<Component> {
    let header = build_header_with_optional_thumbnail(
        &format!("## {title}"),
        thumbnail_url,
        thumbnail_description,
    );
    let container = ContainerBuilder::new()
        .accent_color(Some(NEBULOSA_ACCENT_COLOR))
        .component(header)
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        )
        .component(TextDisplayBuilder::new(truncate_chars(body, 2_000)).build())
        .build();
    vec![Component::Container(container)]
}

const fn snowflake_unix_secs(snowflake: u64) -> u64 {
    ((snowflake >> 22) + DISCORD_EPOCH_MS) / 1_000
}

fn guild_icon_url(guild_id: Id<GuildMarker>, hash: &ImageHash) -> String {
    let ext = if hash.is_animated() { "gif" } else { "webp" };
    format!(
        "https://cdn.discordapp.com/icons/{}/{hash}.{ext}?size=256",
        guild_id.get()
    )
}

fn user_avatar_url(user: &User) -> String {
    avatar_url_from_parts(user.id, user.avatar.as_ref(), user.discriminator)
}

fn current_user_avatar_url(user: &CurrentUser) -> String {
    avatar_url_from_parts(user.id, user.avatar.as_ref(), user.discriminator)
}

fn avatar_url_from_parts(
    user_id: Id<UserMarker>,
    avatar: Option<&ImageHash>,
    discriminator: u16,
) -> String {
    if let Some(hash) = avatar {
        let ext = if hash.is_animated() { "gif" } else { "webp" };
        format!(
            "https://cdn.discordapp.com/avatars/{}/{hash}.{ext}?size=256",
            user_id.get()
        )
    } else if discriminator == 0 {
        let idx = (user_id.get() >> 22) % 6;
        format!("https://cdn.discordapp.com/embed/avatars/{idx}.png")
    } else {
        let idx = discriminator % 5;
        format!("https://cdn.discordapp.com/embed/avatars/{idx}.png")
    }
}
