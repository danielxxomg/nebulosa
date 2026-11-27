//! `/help` interactive Components V2 guide and multilingual case-insensitive autocomplete.

use std::fmt::Write as _;

use nebulosa_app::{CommandAvailability, FluentArgs, HelpEntry, HelpModule};
use nebulosa_domain::Locale;
use twilight_interactions::command::{
    AutocompleteValue, CommandInputData, CommandModel, CommandOption, CreateCommand, CreateOption,
    DescLocalizations,
};
use twilight_model::application::command::{CommandOptionChoice, CommandOptionChoiceValue};
use twilight_model::application::interaction::application_command::CommandData;
use twilight_model::application::interaction::message_component::MessageComponentInteractionData;
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::{
    ButtonStyle, SelectMenuType, SeparatorSpacingSize,
};
use twilight_model::http::interaction::InteractionResponse;
use twilight_util::builder::interaction_response::AutocompleteBuilder;
use twilight_util::builder::message::{
    ActionRowBuilder, ButtonBuilder, ContainerBuilder, SelectMenuBuilder, SelectMenuOptionBuilder,
    SeparatorBuilder, TextDisplayBuilder,
};

use crate::commands::setup::tr;
use crate::commands::{CID_HELP_OVERVIEW, CID_HELP_SELECT, CID_SETUP_HELP};
use crate::components::{
    NEBULOSA_ACCENT_COLOR, truncate_chars, v2_channel_response, v2_update_response,
    validate_v2_components,
};
use crate::{BotDependencies, DiscordError};

fn help_desc_localizations() -> DescLocalizations {
    DescLocalizations::new(
        "Browse active commands and upcoming vertical modules",
        [
            (
                "es-ES",
                "Explora comandos activos y próximos módulos de Nebulosa",
            ),
            (
                "es-419",
                "Explora comandos activos y próximos módulos de Nebulosa",
            ),
            ("ja", "有効なコマンドと今後のモジュール一覧を表示します"),
            ("zh-CN", "浏览可用指令与即将推出的功能模块"),
        ],
    )
}

/// Optional vertical module filter for `/help`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, CommandOption, CreateOption)]
pub enum HelpModuleChoice {
    /// Core commands (/setup, /doctor, /info, /help).
    #[option(name = "Core", value = "core")]
    Core,
    /// Guild configuration (/config).
    #[option(name = "Config", value = "config")]
    Config,
    /// Welcome & Goodbye cards.
    #[option(name = "Welcome & Goodbye", value = "greeting")]
    Greeting,
    /// Moderation suite (/mod).
    #[option(name = "Moderation (/mod)", value = "mod")]
    Moderation,
    /// Support Tickets (/ticket).
    #[option(name = "Tickets (/ticket)", value = "ticket")]
    Tickets,
    /// Economy & XP (/economy).
    #[option(name = "Economy & XP (/economy)", value = "economy")]
    Economy,
    /// Cosmic Fun (/fun).
    #[option(name = "Fun (/fun)", value = "fun")]
    Fun,
}

impl From<HelpModuleChoice> for HelpModule {
    fn from(choice: HelpModuleChoice) -> Self {
        match choice {
            HelpModuleChoice::Core => Self::Core,
            HelpModuleChoice::Config => Self::Config,
            HelpModuleChoice::Greeting => Self::Greeting,
            HelpModuleChoice::Moderation => Self::Moderation,
            HelpModuleChoice::Tickets => Self::Tickets,
            HelpModuleChoice::Economy => Self::Economy,
            HelpModuleChoice::Fun => Self::Fun,
        }
    }
}

/// `/help` slash command submission model.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "help", desc_localizations = "help_desc_localizations")]
pub struct HelpCommand {
    /// Search a command or module across es, en, ja, zh-CN
    #[command(autocomplete = true)]
    pub command: Option<String>,
    /// Filter help guide by vertical module
    pub module: Option<HelpModuleChoice>,
}

#[allow(clippy::needless_continue)]
mod autocomplete_model {
    use twilight_interactions::command::{AutocompleteValue, CommandModel};

    use super::HelpModuleChoice;

    /// `/help` partial autocomplete model.
    #[derive(Debug, Clone, CommandModel)]
    #[command(autocomplete = true)]
    pub struct HelpAutocomplete {
        /// Focused query text typed by the user.
        pub command: AutocompleteValue<String>,
        /// Optional already-selected module filter.
        pub module: Option<HelpModuleChoice>,
    }
}

pub use autocomplete_model::HelpAutocomplete;

/// Handles `/help` slash command execution.
///
/// # Errors
///
/// Returns [`DiscordError`] if parsing or component validation fails.
pub fn handle_command(
    data: &CommandData,
    deps: &BotDependencies,
    locale: Locale,
) -> Result<InteractionResponse, DiscordError> {
    let parsed = HelpCommand::from_interaction(CommandInputData::from(data.clone()))
        .map_err(|err| DiscordError::ParseCommand(err.to_string()))?;

    let components = if let Some(query) = parsed.command.as_deref()
        && !query.trim().is_empty()
    {
        if let Some(entry) = deps.help_catalog.resolve(query) {
            build_entry_detail_components(entry, deps, locale)?
        } else if let Some(module) = HelpModule::from_slug(query) {
            build_module_components(module, deps, locale)?
        } else {
            let mut args = FluentArgs::new();
            args.set("command", query.trim());
            let notice = tr(
                &deps.translator,
                locale,
                "help-unknown-command",
                Some(&args),
                &format!("No command matched `{query}`."),
            );
            build_overview_components(Some(&notice), deps, locale)?
        }
    } else if let Some(module_choice) = parsed.module {
        build_module_components(module_choice.into(), deps, locale)?
    } else {
        build_overview_components(None, deps, locale)?
    };

    v2_channel_response(components, false)
}

/// Handles `/help` live case-insensitive autocomplete powered by [`nebulosa_app::HelpCatalog`].
///
/// # Errors
///
/// Returns [`DiscordError`] if parsing fails.
pub fn handle_autocomplete(
    data: &CommandData,
    deps: &BotDependencies,
    locale: Locale,
) -> Result<InteractionResponse, DiscordError> {
    let parsed = HelpAutocomplete::from_interaction(CommandInputData::from(data.clone()))
        .map_err(|err| DiscordError::ParseCommand(err.to_string()))?;

    let query = match parsed.command {
        AutocompleteValue::Focused(text) | AutocompleteValue::Completed(text) => text,
        AutocompleteValue::None => String::new(),
    };
    let module_filter: Option<HelpModule> = parsed.module.map(Into::into);

    let active_badge = tr(
        &deps.translator,
        locale,
        "help-active-badge",
        None,
        "ACTIVE",
    );
    let upcoming_badge = tr(
        &deps.translator,
        locale,
        "help-upcoming-badge",
        None,
        "UPCOMING",
    );

    let mut matches = deps.help_catalog.search(&query, locale, 25);
    if let Some(filter) = module_filter {
        matches.retain(|entry| entry.module == filter);
    }

    let choices: Vec<CommandOptionChoice> = matches
        .into_iter()
        .take(25)
        .map(|entry| {
            let badge = match entry.availability {
                CommandAvailability::Active => active_badge.clone(),
                CommandAvailability::Upcoming { phase } => format!("{upcoming_badge} · {phase}"),
            };
            let label = truncate_chars(
                &format!("{} — {} [{badge}]", entry.command, entry.title.get(locale)),
                100,
            );
            CommandOptionChoice {
                name: label,
                name_localizations: None,
                value: CommandOptionChoiceValue::String(entry.id.to_owned()),
            }
        })
        .collect();

    Ok(AutocompleteBuilder::new(choices).build())
}

/// Handles interactive `/help` select menu and overview button clicks.
///
/// # Errors
///
/// Returns [`DiscordError`] if component validation fails.
pub fn handle_component(
    component: &MessageComponentInteractionData,
    deps: &BotDependencies,
    locale: Locale,
) -> Result<InteractionResponse, DiscordError> {
    if component.custom_id == CID_SETUP_HELP {
        let components = build_overview_components(None, deps, locale)?;
        return v2_channel_response(components, true);
    }

    if component.custom_id == CID_HELP_OVERVIEW {
        let components = build_overview_components(None, deps, locale)?;
        return v2_update_response(components);
    }

    let selected = component.values.first().map_or("overview", String::as_str);
    let components = if selected == "overview" {
        build_overview_components(None, deps, locale)?
    } else if let Some(module) = HelpModule::from_slug(selected) {
        build_module_components(module, deps, locale)?
    } else if let Some(entry) = deps.help_catalog.resolve(selected) {
        build_entry_detail_components(entry, deps, locale)?
    } else {
        build_overview_components(None, deps, locale)?
    };
    v2_update_response(components)
}

fn build_overview_components(
    notice: Option<&str>,
    deps: &BotDependencies,
    locale: Locale,
) -> Result<Vec<Component>, DiscordError> {
    let title = tr(
        &deps.translator,
        locale,
        "help-title",
        None,
        "Nebulosa Command Matrix",
    );
    let subtitle = tr(
        &deps.translator,
        locale,
        "help-subtitle",
        None,
        "Explore active core commands and upcoming vertical modules.",
    );
    let active_badge = tr(
        &deps.translator,
        locale,
        "help-active-badge",
        None,
        "ACTIVE",
    );
    let upcoming_badge = tr(
        &deps.translator,
        locale,
        "help-upcoming-badge",
        None,
        "UPCOMING",
    );

    let mut body = String::new();
    if let Some(note) = notice {
        let _ = writeln!(body, "{note}\n");
    }

    for entry in deps.help_catalog.entries() {
        let mod_name = tr(
            &deps.translator,
            locale,
            entry.module.ftl_key(),
            None,
            entry.module.slug(),
        );
        let tag = match entry.availability {
            CommandAvailability::Active => format!("✅ `{active_badge}`"),
            CommandAvailability::Upcoming { phase } => format!("🛠️ `{upcoming_badge} · {phase}`"),
        };
        let _ = writeln!(
            body,
            "{tag} **{}** ({mod_name}) — {}",
            entry.command,
            entry.summary.get(locale)
        );
    }

    let tip = tr(
        &deps.translator,
        locale,
        "help-footer-tip",
        None,
        "Tip: use `/help command:` autocomplete.",
    );

    let container = ContainerBuilder::new()
        .accent_color(Some(NEBULOSA_ACCENT_COLOR))
        .component(
            TextDisplayBuilder::new(truncate_chars(&format!("## {title}\n{subtitle}"), 2_000))
                .build(),
        )
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        )
        .component(TextDisplayBuilder::new(truncate_chars(&body, 2_000)).build())
        .component(TextDisplayBuilder::new(truncate_chars(&tip, 2_000)).build())
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        )
        .component(
            ActionRowBuilder::new()
                .component(build_help_select_menu(deps, locale, None))
                .build(),
        )
        .build();

    let components = vec![Component::Container(container)];
    validate_v2_components(&components)?;
    Ok(components)
}

fn build_module_components(
    module: HelpModule,
    deps: &BotDependencies,
    locale: Locale,
) -> Result<Vec<Component>, DiscordError> {
    let mod_label = tr(
        &deps.translator,
        locale,
        module.ftl_key(),
        None,
        module.slug(),
    );
    let active_badge = tr(
        &deps.translator,
        locale,
        "help-active-badge",
        None,
        "ACTIVE",
    );
    let upcoming_badge = tr(
        &deps.translator,
        locale,
        "help-upcoming-badge",
        None,
        "UPCOMING",
    );

    let mut body = String::new();
    for entry in deps.help_catalog.by_module(module) {
        let tag = match entry.availability {
            CommandAvailability::Active => format!("✅ `{active_badge}`"),
            CommandAvailability::Upcoming { phase } => format!("🛠️ `{upcoming_badge} · {phase}`"),
        };
        let _ = writeln!(
            body,
            "{tag} **{}** — {}\n`{}`",
            entry.command,
            entry.summary.get(locale),
            entry.usage
        );
    }

    let container = ContainerBuilder::new()
        .accent_color(Some(NEBULOSA_ACCENT_COLOR))
        .component(
            TextDisplayBuilder::new(truncate_chars(&format!("## {mod_label}"), 2_000)).build(),
        )
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        )
        .component(TextDisplayBuilder::new(truncate_chars(&body, 2_000)).build())
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        )
        .component(
            ActionRowBuilder::new()
                .component(build_help_select_menu(deps, locale, Some(module.slug())))
                .build(),
        )
        .component(
            ActionRowBuilder::new()
                .component(
                    ButtonBuilder::new(ButtonStyle::Secondary)
                        .custom_id(CID_HELP_OVERVIEW)
                        .label(truncate_chars(
                            &tr(
                                &deps.translator,
                                locale,
                                "help-btn-overview",
                                None,
                                "All Modules",
                            ),
                            80,
                        ))
                        .build(),
                )
                .build(),
        )
        .build();

    let components = vec![Component::Container(container)];
    validate_v2_components(&components)?;
    Ok(components)
}

fn build_entry_detail_components(
    entry: &HelpEntry,
    deps: &BotDependencies,
    locale: Locale,
) -> Result<Vec<Component>, DiscordError> {
    let mod_label = tr(
        &deps.translator,
        locale,
        entry.module.ftl_key(),
        None,
        entry.module.slug(),
    );
    let badge = match entry.availability {
        CommandAvailability::Active => {
            format!(
                "✅ `{}`",
                tr(
                    &deps.translator,
                    locale,
                    "help-active-badge",
                    None,
                    "ACTIVE"
                )
            )
        }
        CommandAvailability::Upcoming { phase } => {
            format!(
                "🛠️ `{} · {phase}`",
                tr(
                    &deps.translator,
                    locale,
                    "help-upcoming-badge",
                    None,
                    "UPCOMING",
                )
            )
        }
    };

    let mut body = String::new();
    let _ = writeln!(body, "{badge}");
    let _ = writeln!(
        body,
        "• **{}:** {mod_label}",
        tr(
            &deps.translator,
            locale,
            "help-module-label",
            None,
            "Module"
        ),
    );
    let _ = writeln!(
        body,
        "• **{}:** `{}`",
        tr(&deps.translator, locale, "help-usage-label", None, "Usage"),
        entry.usage
    );
    let _ = writeln!(
        body,
        "• **{}:** {}",
        tr(
            &deps.translator,
            locale,
            "help-aliases-label",
            None,
            "Aliases"
        ),
        entry.aliases.join(", ")
    );
    let _ = write!(body, "\n{}", entry.summary.get(locale));

    let container = ContainerBuilder::new()
        .accent_color(Some(NEBULOSA_ACCENT_COLOR))
        .component(
            TextDisplayBuilder::new(truncate_chars(
                &format!("## {} · {}", entry.command, entry.title.get(locale)),
                2_000,
            ))
            .build(),
        )
        .component(help_separator())
        .component(TextDisplayBuilder::new(truncate_chars(&body, 2_000)).build())
        .component(help_separator())
        .component(
            ActionRowBuilder::new()
                .component(build_help_select_menu(deps, locale, Some(entry.id)))
                .build(),
        )
        .component(build_overview_button_row(deps, locale))
        .build();

    let components = vec![Component::Container(container)];
    validate_v2_components(&components)?;
    Ok(components)
}

fn help_separator() -> Component {
    Component::Separator(
        SeparatorBuilder::new()
            .spacing(SeparatorSpacingSize::Small)
            .divider(true)
            .build(),
    )
}

fn build_overview_button_row(deps: &BotDependencies, locale: Locale) -> Component {
    let label = tr(
        &deps.translator,
        locale,
        "help-btn-overview",
        None,
        "All Modules",
    );
    Component::ActionRow(
        ActionRowBuilder::new()
            .component(
                ButtonBuilder::new(ButtonStyle::Secondary)
                    .custom_id(CID_HELP_OVERVIEW)
                    .label(truncate_chars(&label, 80))
                    .build(),
            )
            .build(),
    )
}

fn build_help_select_menu(
    deps: &BotDependencies,
    locale: Locale,
    selected: Option<&str>,
) -> twilight_model::channel::message::component::SelectMenu {
    let mut menu = SelectMenuBuilder::new(CID_HELP_SELECT, SelectMenuType::Text)
        .placeholder(truncate_chars(
            &tr(
                &deps.translator,
                locale,
                "help-select-placeholder",
                None,
                "Inspect a module or command...",
            ),
            150,
        ))
        .min_values(1)
        .max_values(1);

    for module in HelpModule::ALL {
        let label = tr(
            &deps.translator,
            locale,
            module.ftl_key(),
            None,
            module.slug(),
        );
        menu = menu.option(
            SelectMenuOptionBuilder::new(truncate_chars(&label, 100), module.slug())
                .default(selected == Some(module.slug())),
        );
    }
    menu.build()
}
