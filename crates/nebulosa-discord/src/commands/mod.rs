//! Native Components V2 slash commands, autocomplete, and component routing.

pub mod config;
pub mod doctor;
pub mod economy;
pub mod fun;
pub mod greeting;
pub mod help;
pub mod info;
pub mod moderation;
pub mod setup;
pub mod ticket;

use nebulosa_domain::{GuildId, Locale};
use twilight_cache_inmemory::DefaultInMemoryCache;
use twilight_interactions::command::CreateCommand as _;
use twilight_model::application::command::Command;
use twilight_model::application::interaction::{Interaction, InteractionData, InteractionType};
use twilight_model::http::interaction::InteractionResponse;

use crate::BotDependencies;
use crate::components::build_stale_component_response;
use crate::error::{DiscordError, build_ephemeral_error_response};

/// V2 `custom_id` for the `/setup` locale dropdown.
pub const CID_SETUP_LOCALE: &str = "v2:setup:locale";
/// V2 `custom_id` for toggling `SetupPolicy`.
pub const CID_SETUP_POLICY_TOGGLE: &str = "v2:setup:policy_toggle";
/// V2 `custom_id` for refreshing the `/setup` dashboard.
pub const CID_SETUP_REFRESH: &str = "v2:setup:refresh";
/// V2 `custom_id` for opening `/doctor` diagnostics from `/setup`.
pub const CID_SETUP_DOCTOR: &str = "v2:setup:doctor";
/// V2 `custom_id` for opening `/help` from `/setup`.
pub const CID_SETUP_HELP: &str = "v2:setup:help";
/// V2 `custom_id` for refreshing `/doctor`.
pub const CID_DOCTOR_REFRESH: &str = "v2:doctor:refresh";
/// V2 `custom_id` for `/help` module/command select menu.
pub const CID_HELP_SELECT: &str = "v2:help:select";
/// V2 `custom_id` for returning to `/help` module overview.
pub const CID_HELP_OVERVIEW: &str = "v2:help:overview";

/// Builds the clean slash command tree for startup registration (`set_global_commands`
/// or `set_guild_commands`).
#[must_use]
pub fn registered_commands() -> Vec<Command> {
    vec![
        setup::SetupCommand::create_command().into(),
        doctor::DoctorCommand::create_command().into(),
        info::InfoCommand::create_command().into(),
        help::HelpCommand::create_command().into(),
        config::create_command(),
        greeting::create_command(),
        moderation::create_command(),
        ticket::create_command(),
        economy::create_command(),
        fun::create_command(),
    ]
}

/// Resolves the active locale for an incoming interaction (`GuildConfig` -> Discord
/// interaction locale -> `fallback`).
pub async fn resolve_interaction_locale(
    interaction: &Interaction,
    deps: &BotDependencies,
    fallback: Locale,
) -> Locale {
    if let Some(gid_raw) = interaction.guild_id
        && let Ok(gid) = GuildId::new(gid_raw.get())
        && let Ok(locale) = deps.guild_configs.get_locale(gid).await
    {
        return locale;
    }
    interaction
        .locale
        .as_deref()
        .or(interaction.guild_locale.as_deref())
        .and_then(|tag| Locale::from_discord_tag(tag).ok())
        .unwrap_or(fallback)
}

/// Dispatches an incoming Discord [`Interaction`] into a validated [`InteractionResponse`].
///
/// Zero legacy `custom_id` fallbacks exist: unknown or stale component interactions
/// answer ephemerally instructing admins to recreate panels via `/setup`.
pub async fn dispatch_interaction(
    interaction: &Interaction,
    cache: &DefaultInMemoryCache,
    deps: &BotDependencies,
    default_locale: Locale,
    shard_count: u32,
) -> InteractionResponse {
    let locale = resolve_interaction_locale(interaction, deps, default_locale).await;

    let result: Result<InteractionResponse, DiscordError> = match interaction.kind {
        InteractionType::ApplicationCommand => {
            if let Some(InteractionData::ApplicationCommand(cmd)) = interaction.data.as_ref() {
                match cmd.name.as_str() {
                    "setup" => setup::handle_command(interaction, cmd, cache, deps).await,
                    "doctor" => doctor::handle_command(interaction, cache, deps).await,
                    "info" => {
                        info::handle_command(interaction, cmd, cache, deps, locale, shard_count)
                            .await
                    }
                    "help" => help::handle_command(cmd, deps, locale),
                    "config" => config::handle_interaction(interaction, cmd, cache, deps).await,
                    "greeting" => greeting::handle_interaction(interaction, cmd, cache, deps).await,
                    "mod" => moderation::handle_interaction(interaction, cmd, cache, deps).await,
                    "ticket" => ticket::handle_interaction(interaction, cmd, cache, deps).await,
                    "economy" => economy::handle_interaction(interaction, cmd, cache, deps).await,
                    "fun" => fun::handle_interaction(interaction, cmd, cache, deps).await,
                    other => Err(DiscordError::ParseCommand(format!(
                        "unknown slash command `{other}`"
                    ))),
                }
            } else {
                Err(DiscordError::ParseCommand(
                    "missing application command payload".to_owned(),
                ))
            }
        }
        InteractionType::ApplicationCommandAutocomplete => {
            if let Some(InteractionData::ApplicationCommand(cmd)) = interaction.data.as_ref()
                && cmd.name == "help"
            {
                help::handle_autocomplete(cmd, deps, locale)
            } else {
                Ok(
                    twilight_util::builder::interaction_response::AutocompleteBuilder::new([])
                        .build(),
                )
            }
        }
        InteractionType::MessageComponent => {
            if let Some(InteractionData::MessageComponent(comp)) = interaction.data.as_ref() {
                match comp.custom_id.as_str() {
                    CID_SETUP_LOCALE | CID_SETUP_POLICY_TOGGLE | CID_SETUP_REFRESH => {
                        setup::handle_component(interaction, comp, cache, deps).await
                    }
                    CID_SETUP_DOCTOR | CID_DOCTOR_REFRESH => {
                        doctor::handle_component(interaction, comp, cache, deps).await
                    }
                    CID_SETUP_HELP | CID_HELP_SELECT | CID_HELP_OVERVIEW => {
                        help::handle_component(comp, deps, locale)
                    }
                    id if id.starts_with(ticket::CID_TICKET_PREFIX) => {
                        ticket::handle_component(interaction, comp, cache, deps).await
                    }
                    id if id.starts_with(economy::CID_ECONOMY_LB_PREFIX) => {
                        economy::handle_component(interaction, comp, cache, deps).await
                    }
                    _ => build_stale_component_response(locale, &deps.translator),
                }
            } else {
                build_stale_component_response(locale, &deps.translator)
            }
        }
        InteractionType::ModalSubmit => {
            if let Some(InteractionData::ModalSubmit(modal)) = interaction.data.as_ref()
                && modal
                    .custom_id
                    .starts_with(ticket::CID_TICKET_MODAL_OPEN_PREFIX)
            {
                ticket::handle_modal_submit(interaction, modal, cache, deps).await
            } else {
                build_stale_component_response(locale, &deps.translator)
            }
        }
        _ => Err(DiscordError::Validation(
            "unsupported interaction type".to_owned(),
        )),
    };

    match result {
        Ok(resp) => resp,
        Err(err) => {
            tracing::warn!(error = %err, kind = ?interaction.kind, "interaction handled with localized error");
            build_ephemeral_error_response(&err, locale, &deps.translator)
        }
    }
}
