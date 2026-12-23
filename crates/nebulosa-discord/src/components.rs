//! Native Discord Components V2 builders, cosmic theme constants, and validation.

use nebulosa_app::Translator;
use nebulosa_domain::Locale;
use twilight_model::channel::message::component::{
    MediaGallery, MediaGalleryItem, SeparatorSpacingSize, UnfurledMediaItem,
};
use twilight_model::channel::message::{AllowedMentions, Component, MessageFlags};
use twilight_model::http::interaction::InteractionResponse;
use twilight_util::builder::interaction_response::{ChannelMessageBuilder, UpdateMessageBuilder};
use twilight_util::builder::message::{
    ContainerBuilder, FileDisplayBuilder, SectionBuilder, SeparatorBuilder, TextDisplayBuilder,
    ThumbnailBuilder,
};
use twilight_validate::component::{COMPONENT_V2_COUNT, component_v2};

use crate::DiscordError;

/// Primary cosmic-violet accent color (`#9B5DE5`).
pub const NEBULOSA_ACCENT_COLOR: u32 = 0x009B_5DE5;
/// Secondary cosmic-orchid highlight (`#A855F7`).
pub const NEBULOSA_ORCHID_COLOR: u32 = 0x00A8_55F7;
/// Success emerald accent (`#22C55E`).
pub const NEBULOSA_SUCCESS_ACCENT_COLOR: u32 = 0x0022_C55E;
/// Warning amber accent (`#F59E0B`).
pub const NEBULOSA_WARN_ACCENT_COLOR: u32 = 0x00F5_9E0B;
/// Error crimson accent (`#EF4444`).
pub const NEBULOSA_ERROR_ACCENT_COLOR: u32 = 0x00EF_4444;

/// Returns an [`AllowedMentions`] disallowing all `@everyone`, `@here`, role, user,
/// and replied-user pings by default.
#[must_use]
pub const fn no_allowed_mentions() -> AllowedMentions {
    AllowedMentions {
        parse: Vec::new(),
        replied_user: false,
        roles: Vec::new(),
        users: Vec::new(),
    }
}

/// Validates all root components against `twilight_validate::component::component_v2`
/// and verifies total recursive component count stays within `COMPONENT_V2_COUNT` (`40`).
///
/// # Errors
///
/// Returns [`DiscordError::Validation`] if any component violates Discord V2 rules.
pub fn validate_v2_components(components: &[Component]) -> Result<(), DiscordError> {
    if components.is_empty() {
        return Err(DiscordError::Validation(
            "components list cannot be empty".to_owned(),
        ));
    }
    let mut total_count = 0usize;
    for component in components {
        component_v2(component).map_err(|err| DiscordError::Validation(err.to_string()))?;
        total_count = total_count.saturating_add(component.component_count());
    }
    if total_count > COMPONENT_V2_COUNT {
        return Err(DiscordError::Validation(format!(
            "total recursive V2 component count {total_count} exceeds limit {COMPONENT_V2_COUNT}"
        )));
    }
    Ok(())
}

/// Safely truncates `text` to at most `max_chars` Unicode scalar values, appending `…`
/// when truncated.
#[must_use]
pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let char_count = text.chars().count();
    if char_count <= max_chars {
        return text.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = text.chars().take(keep).collect();
    out.push('…');
    out
}

/// Builds and validates a minimal Components V2 status container.
///
/// # Errors
///
/// Returns [`DiscordError::Validation`] if the built components exceed Discord V2 limits.
pub fn build_v2_status_components(title: &str, body: &str) -> Result<Vec<Component>, DiscordError> {
    let container = ContainerBuilder::new()
        .accent_color(Some(NEBULOSA_ACCENT_COLOR))
        .component(TextDisplayBuilder::new(truncate_chars(&format!("## {title}"), 2_000)).build())
        .component(TextDisplayBuilder::new(truncate_chars(body, 2_000)).build())
        .build();
    let components = vec![Component::Container(container)];
    validate_v2_components(&components)?;
    Ok(components)
}

/// Builds an [`UnfurledMediaItem`] pointing to `url` (HTTPS CDN or `attachment://<name>`).
#[must_use]
pub fn unfurled_media(url: impl Into<String>) -> UnfurledMediaItem {
    UnfurledMediaItem {
        content_type: None,
        height: None,
        proxy_url: None,
        url: url.into(),
        width: None,
    }
}

/// Builds a `Section` with a `Thumbnail` accessory when `thumbnail_url` is present,
/// or a plain `TextDisplay` header when `None`.
#[must_use]
pub fn build_header_with_optional_thumbnail(
    markdown: &str,
    thumbnail_url: Option<String>,
    thumbnail_description: Option<String>,
) -> Component {
    let text = TextDisplayBuilder::new(truncate_chars(markdown, 2_000)).build();
    if let Some(url) = thumbnail_url {
        let mut thumb = ThumbnailBuilder::new(unfurled_media(url));
        if let Some(desc) = thumbnail_description {
            thumb = thumb.description(truncate_chars(&desc, 1_024));
        }
        Component::Section(SectionBuilder::new(thumb.build()).component(text).build())
    } else {
        Component::TextDisplay(text)
    }
}

/// Builds a Components V2 container embedding a rendered visual card attachment via
/// `MediaGallery` (`attachment://card.webp` or `attachment://card.png`).
///
/// # Errors
///
/// Returns [`DiscordError::Validation`] if component limits are violated.
pub fn build_v2_card_attachment_components(
    title: Option<&str>,
    body: &str,
    attachment_filename: &str,
    description: Option<&str>,
    accent_color: u32,
) -> Result<Vec<Component>, DiscordError> {
    let mut container = ContainerBuilder::new().accent_color(Some(accent_color));
    if let Some(title_text) = title
        && !title_text.trim().is_empty()
    {
        container =
            container.component(TextDisplayBuilder::new(truncate_chars(title_text, 2_000)).build());
    }
    if !body.trim().is_empty() {
        container =
            container.component(TextDisplayBuilder::new(truncate_chars(body, 2_000)).build());
    }
    container = container.component(
        SeparatorBuilder::new()
            .spacing(SeparatorSpacingSize::Small)
            .divider(true)
            .build(),
    );

    let gallery = Component::MediaGallery(MediaGallery {
        id: None,
        items: vec![MediaGalleryItem {
            description: description.map(|d| truncate_chars(d, 1_024)),
            media: unfurled_media(format!("attachment://{attachment_filename}")),
            spoiler: None,
        }],
    });
    container = container.component(gallery);

    let components = vec![Component::Container(container.build())];
    validate_v2_components(&components)?;
    Ok(components)
}

/// Builds a Components V2 container embedding a binary/archive file attachment via
/// `FileDisplay` referencing `attachment://<filename>`.
///
/// # Errors
///
/// Returns [`DiscordError::Validation`] if `attachment_filename` is empty or
/// component limits are violated.
pub fn build_v2_file_attachment_components(
    summary_markdown: &str,
    attachment_filename: &str,
    accent_color: u32,
) -> Result<Vec<Component>, DiscordError> {
    let trimmed_filename = attachment_filename.trim();
    if trimmed_filename.is_empty() {
        return Err(DiscordError::Validation(
            "attachment filename cannot be empty".to_owned(),
        ));
    }

    let mut container = ContainerBuilder::new().accent_color(Some(accent_color));
    if !summary_markdown.trim().is_empty() {
        container = container.component(
            TextDisplayBuilder::new(truncate_chars(summary_markdown.trim(), 2_000)).build(),
        );
        container = container.component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        );
    }

    let file = Component::File(
        FileDisplayBuilder::new(unfurled_media(format!("attachment://{trimmed_filename}"))).build(),
    );
    container = container.component(file);

    let components = vec![Component::Container(container.build())];
    validate_v2_components(&components)?;
    Ok(components)
}

/// Builds a validated [`InteractionResponse`] (`ChannelMessageWithSource`) with
/// `.flags(...)` strictly called before `.components(...)`.
///
/// # Errors
///
/// Returns [`DiscordError::Validation`] if V2 component validation fails.
pub fn v2_channel_response(
    components: Vec<Component>,
    ephemeral: bool,
) -> Result<InteractionResponse, DiscordError> {
    validate_v2_components(&components)?;
    let flags = if ephemeral {
        MessageFlags::EPHEMERAL | MessageFlags::IS_COMPONENTS_V2
    } else {
        MessageFlags::IS_COMPONENTS_V2
    };
    Ok(ChannelMessageBuilder::new()
        .flags(flags)
        .allowed_mentions(no_allowed_mentions())
        .components(components)
        .build())
}

/// Builds a validated [`InteractionResponse`] (`UpdateMessage`) with
/// `.flags(MessageFlags::IS_COMPONENTS_V2)` strictly called before `.components(...)`.
///
/// # Errors
///
/// Returns [`DiscordError::Validation`] if V2 component validation fails.
pub fn v2_update_response(components: Vec<Component>) -> Result<InteractionResponse, DiscordError> {
    validate_v2_components(&components)?;
    Ok(UpdateMessageBuilder::new()
        .flags(MessageFlags::IS_COMPONENTS_V2)
        .allowed_mentions(no_allowed_mentions())
        .components(components)
        .build())
}

/// Builds an ephemeral Components V2 response for unknown or legacy `custom_id`
/// interactions, instructing admins to recreate panels via `/setup`.
///
/// # Errors
///
/// Returns [`DiscordError::Validation`] if V2 validation fails.
pub fn build_stale_component_response(
    locale: Locale,
    translator: &Translator,
) -> Result<InteractionResponse, DiscordError> {
    let text = translator
        .translate(locale, "error-stale-component", None)
        .unwrap_or_else(|_| {
            "This panel interaction is outdated. Ask an administrator to recreate it via `/setup`."
                .to_owned()
        });
    let container = ContainerBuilder::new()
        .accent_color(Some(NEBULOSA_WARN_ACCENT_COLOR))
        .component(TextDisplayBuilder::new(truncate_chars(&text, 2_000)).build())
        .build();
    v2_channel_response(vec![Component::Container(container)], true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_attachment_and_stale_component_pass_v2_validation()
    -> Result<(), Box<dyn std::error::Error>> {
        let components = build_v2_card_attachment_components(
            Some("## Welcome"),
            "Welcome to Nebula!",
            "card.webp",
            Some("Animated WebP welcome card"),
            NEBULOSA_ACCENT_COLOR,
        )?;
        validate_v2_components(&components)?;
        let json = serde_json::to_string(&components)?;
        assert!(json.contains("attachment://card.webp"));

        let translator = Translator::new()?;
        let stale = build_stale_component_response(Locale::En, &translator)?;
        let data = stale.data.as_ref().ok_or("missing data")?;
        assert_eq!(
            data.flags,
            Some(MessageFlags::EPHEMERAL | MessageFlags::IS_COMPONENTS_V2)
        );
        assert_eq!(data.allowed_mentions, Some(no_allowed_mentions()));
        let stale_components = data.components.as_ref().ok_or("missing components")?;
        validate_v2_components(stale_components)?;
        let stale_json = serde_json::to_string(stale_components)?;
        assert!(stale_json.contains("/setup"));
        Ok(())
    }
}
