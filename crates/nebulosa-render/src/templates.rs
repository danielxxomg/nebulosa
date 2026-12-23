//! Cosmic-tech visual card templates localized via Fluent across `es`, `en`, `ja`, and `zh-CN`.

use std::sync::Arc;

use fluent::FluentArgs;
use nebulosa_app::{CardKind, Translator};
use nebulosa_domain::Locale;
use takumi::prelude::{LengthUnit, Node, Style, StyleSheet};

use crate::RenderError;
use crate::assets::{LOGO_IMAGE_KEY, banana_image_key};

/// Standard visual card width in pixels.
pub const CARD_WIDTH: u32 = 960;
/// Standard visual card height in pixels.
pub const CARD_HEIGHT: u32 = 320;

const MAX_USERNAME_CHARS: usize = 26;
const MAX_GUILD_CHARS: usize = 32;
const DEFAULT_FALLBACK_NAME: &str = "Traveler";

const CARD_STYLESHEET_CSS: &str = r"
@keyframes nebula-pulse {
  0% { opacity: 0.45; transform: scale(0.97); }
  50% { opacity: 0.95; transform: scale(1.03); }
  100% { opacity: 0.45; transform: scale(0.97); }
}

@keyframes orbit-beacon {
  0% { opacity: 0.5; transform: scale(0.92); }
  50% { opacity: 1; transform: scale(1.12); }
  100% { opacity: 0.5; transform: scale(0.92); }
}

@keyframes shimmer-sweep {
  0% { opacity: 0.68; transform: translateX(-8px); }
  50% { opacity: 1; transform: translateX(8px); }
  100% { opacity: 0.68; transform: translateX(-8px); }
}

.card-root {
  display: flex;
  flex-direction: row;
  align-items: center;
  position: relative;
  width: 960px;
  height: 320px;
  padding: 24px;
  overflow: hidden;
  background-color: #070913;
  background-image:
    radial-gradient(circle at 18% 24%, rgba(155, 93, 229, 0.34) 0%, transparent 52%),
    radial-gradient(circle at 86% 82%, rgba(0, 229, 255, 0.24) 0%, transparent 50%),
    linear-gradient(135deg, #070913 0%, #100b26 52%, #170f36 100%);
  color: #f4f2ff;
}

.card-root--goodbye {
  background-image:
    radial-gradient(circle at 18% 24%, rgba(0, 229, 255, 0.26) 0%, transparent 52%),
    radial-gradient(circle at 84% 78%, rgba(155, 93, 229, 0.25) 0%, transparent 52%),
    linear-gradient(135deg, #060914 0%, #0b1228 55%, #12102c 100%);
}

.card-root--dorada {
  background-image:
    radial-gradient(circle at 18% 25%, rgba(253, 224, 71, 0.42) 0%, transparent 54%),
    radial-gradient(circle at 85% 80%, rgba(245, 158, 11, 0.32) 0%, transparent 52%),
    linear-gradient(135deg, #120b05 0%, #1d1226 52%, #2b1a07 100%);
}

.card-frame {
  display: flex;
  flex-direction: row;
  align-items: center;
  position: relative;
  width: 100%;
  height: 100%;
  padding: 24px 28px;
  gap: 28px;
  border-radius: 22px;
  border: 2px solid rgba(168, 85, 247, 0.52);
  background-color: rgba(14, 12, 32, 0.78);
  box-shadow: 0 0 28px rgba(155, 93, 229, 0.28);
}

.card-frame--goodbye {
  border: 2px solid rgba(0, 229, 255, 0.45);
  box-shadow: 0 0 24px rgba(0, 229, 255, 0.22);
}

.card-frame--dorada {
  border: 2px solid rgba(253, 224, 71, 0.85);
  background-color: rgba(24, 16, 12, 0.82);
  box-shadow: 0 0 32px rgba(250, 204, 21, 0.42);
}

.emblem-stage {
  display: flex;
  align-items: center;
  justify-content: center;
  position: relative;
  width: 184px;
  height: 184px;
  flex-shrink: 0;
}

.emblem-halo {
  position: absolute;
  width: 176px;
  height: 176px;
  border-radius: 999px;
  border: 2px solid rgba(0, 229, 255, 0.55);
  background-image: radial-gradient(circle at 50% 50%, rgba(168, 85, 247, 0.35) 0%, transparent 72%);
  animation: nebula-pulse 1200ms ease-in-out infinite;
}

.emblem-halo--goodbye {
  border: 2px solid rgba(0, 229, 255, 0.45);
  background-image: radial-gradient(circle at 50% 50%, rgba(0, 229, 255, 0.28) 0%, transparent 72%);
}

.emblem-halo--dorada {
  border: 2px solid rgba(253, 224, 71, 0.9);
  background-image: radial-gradient(circle at 50% 50%, rgba(253, 224, 71, 0.45) 0%, transparent 72%);
}

.emblem-img {
  width: 148px;
  height: 148px;
  object-fit: contain;
}

.content-col {
  display: flex;
  flex-direction: column;
  justify-content: space-between;
  flex: 1;
  min-width: 0;
  height: 100%;
}

.header-row {
  display: flex;
  flex-direction: row;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
}

.brand-pill {
  display: flex;
  flex-direction: row;
  align-items: center;
  gap: 8px;
  padding: 6px 14px;
  border-radius: 999px;
  border: 1px solid rgba(168, 85, 247, 0.55);
  background-color: rgba(155, 93, 229, 0.22);
}

.brand-pill--dorada {
  border: 1px solid rgba(253, 224, 71, 0.78);
  background-color: rgba(245, 158, 11, 0.26);
}

.beacon-dot {
  width: 10px;
  height: 10px;
  border-radius: 999px;
  background-color: #00e5ff;
  animation: orbit-beacon 1200ms ease-in-out infinite;
}

.beacon-dot--goodbye {
  background-color: #9b5de5;
}

.beacon-dot--dorada {
  background-color: #fde047;
}

.brand-label {
  font-size: 15px;
  font-weight: 700;
  letter-spacing: 1.5px;
  color: #e9d5ff;
}

.brand-label--dorada {
  color: #fef08a;
}

.badge-chip {
  padding: 6px 14px;
  border-radius: 999px;
  font-size: 14px;
  font-weight: 600;
  color: #00e5ff;
  border: 1px solid rgba(0, 229, 255, 0.42);
  background-color: rgba(0, 229, 255, 0.12);
}

.badge-chip--dorada {
  color: #fde047;
  border: 1px solid rgba(253, 224, 71, 0.75);
  background-color: rgba(245, 158, 11, 0.22);
}

.hero-block {
  display: flex;
  flex-direction: column;
  gap: 8px;
  min-width: 0;
}

.title-text {
  font-size: 32px;
  font-weight: 700;
  line-height: 1.22;
  color: #ffffff;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.title-text--dorada {
  color: #fef08a;
}

.body-text {
  font-size: 18px;
  font-weight: 400;
  line-height: 1.38;
  color: #cbd5e1;
  max-lines: 2;
  overflow: hidden;
}

.cta-text {
  font-size: 14px;
  font-weight: 600;
  color: #c084fc;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.progress-track {
  display: flex;
  flex-direction: row;
  align-items: center;
  position: relative;
  width: 100%;
  height: 16px;
  border-radius: 999px;
  overflow: hidden;
  border: 1px solid rgba(168, 85, 247, 0.45);
  background-color: rgba(15, 23, 42, 0.9);
}

.progress-fill {
  height: 100%;
  border-radius: 999px;
  background-image: linear-gradient(90deg, #9b5de5 0%, #ff2e97 55%, #00e5ff 100%);
}

.progress-fill--dorada {
  background-image: linear-gradient(90deg, #f59e0b 0%, #fde047 60%, #ffffff 100%);
}

.progress-shimmer {
  position: absolute;
  top: 0px;
  right: 0px;
  bottom: 0px;
  width: 72px;
  border-radius: 999px;
  background-image: linear-gradient(90deg, transparent 0%, rgba(255, 255, 255, 0.35) 50%, transparent 100%);
  animation: shimmer-sweep 1200ms ease-in-out infinite;
}

.metric-row {
  display: flex;
  flex-direction: row;
  align-items: center;
  gap: 12px;
}

.metric-pill {
  padding: 5px 12px;
  border-radius: 10px;
  font-size: 15px;
  font-weight: 600;
  color: #f8fafc;
  border: 1px solid rgba(148, 163, 184, 0.35);
  background-color: rgba(30, 41, 59, 0.72);
}

.rank-footer {
  display: flex;
  flex-direction: column;
  gap: 10px;
  width: 100%;
}
";

/// Parses and validates the shared cosmic-tech Takumi CSS stylesheet.
///
/// # Errors
///
/// Returns [`RenderError::Css`] if parsing fails or any declaration is ignored.
pub(crate) fn build_card_stylesheet() -> Result<Arc<StyleSheet>, RenderError> {
    let sheet =
        StyleSheet::parse(CARD_STYLESHEET_CSS).map_err(|err| RenderError::Css(err.to_string()))?;
    if let Some(ignored) = sheet.ignored_declarations().first() {
        return Err(RenderError::Css(format!(
            "unsupported CSS declaration in card stylesheet: {ignored:?}"
        )));
    }
    Ok(Arc::new(sheet))
}

/// Sanitizes untrusted display strings (strips control, isolate, and bidi override chars)
/// and safely truncates to `max_chars` with an ellipsis if needed.
#[must_use]
pub fn sanitize_display_text(input: &str, max_chars: usize) -> String {
    let mut normalized = String::with_capacity(input.len());
    let mut prev_space = false;

    for ch in input.chars() {
        if is_bidi_or_isolate(ch) {
            continue;
        }
        if ch.is_control() || ch.is_whitespace() {
            if !normalized.is_empty() && !prev_space {
                normalized.push(' ');
                prev_space = true;
            }
            continue;
        }
        normalized.push(ch);
        prev_space = false;
    }

    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return DEFAULT_FALLBACK_NAME.to_owned();
    }

    if max_chars == 0 {
        return String::new();
    }

    let total_chars = trimmed.chars().count();
    if total_chars <= max_chars {
        return trimmed.to_owned();
    }

    if max_chars == 1 {
        return "…".to_owned();
    }

    let mut out: String = trimmed.chars().take(max_chars - 1).collect();
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}

const fn is_bidi_or_isolate(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Builds a localized Takumi node tree for `kind` in `locale`.
///
/// # Errors
///
/// Returns [`RenderError::I18n`] if any Fluent message fails formatting.
pub(crate) fn build_card_node(
    kind: &CardKind,
    locale: Locale,
    translator: &Translator,
) -> Result<Node, RenderError> {
    let brand = sanitize_card_copy(&translator.translate(locale, "brand-name", None)?);

    match kind {
        CardKind::Welcome {
            username,
            guild_name,
        } => build_welcome_node(locale, translator, &brand, username, guild_name),
        CardKind::Goodbye {
            username,
            guild_name,
        } => build_goodbye_node(locale, translator, &brand, username, guild_name),
        CardKind::Rank {
            username,
            level,
            xp,
            rank,
            coins,
            base_xp,
        } => build_rank_node(
            locale, translator, &brand, username, *level, *xp, *rank, *coins, *base_xp,
        ),
        CardKind::Banana {
            username,
            asset_filename,
            length_cm,
            is_dorada,
        } => build_banana_node(
            locale,
            translator,
            &brand,
            username,
            asset_filename,
            *length_cm,
            *is_dorada,
        ),
    }
}

fn build_welcome_node(
    locale: Locale,
    translator: &Translator,
    brand: &str,
    username: &str,
    guild_name: &str,
) -> Result<Node, RenderError> {
    let safe_user = sanitize_display_text(username, MAX_USERNAME_CHARS);
    let safe_guild = sanitize_display_text(guild_name, MAX_GUILD_CHARS);

    let mut args = FluentArgs::new();
    args.set("user", safe_user.as_str());
    args.set("guild", safe_guild.as_str());

    let title =
        sanitize_card_copy(&translator.translate(locale, "greeting-welcome-title", Some(&args))?);
    let body =
        sanitize_card_copy(&translator.translate(locale, "greeting-welcome-body", Some(&args))?);
    let cta = sanitize_card_copy(&translator.translate(locale, "greeting-welcome-cta", None)?);

    Ok(card_shell(
        CardTone::Nebula,
        LOGO_IMAGE_KEY,
        brand,
        &safe_guild,
        vec![
            Node::text(title).with_class_name("title-text"),
            Node::text(body).with_class_name("body-text"),
        ],
        Node::text(cta).with_class_name("cta-text"),
    ))
}

fn build_goodbye_node(
    locale: Locale,
    translator: &Translator,
    brand: &str,
    username: &str,
    guild_name: &str,
) -> Result<Node, RenderError> {
    let safe_user = sanitize_display_text(username, MAX_USERNAME_CHARS);
    let safe_guild = sanitize_display_text(guild_name, MAX_GUILD_CHARS);

    let mut args = FluentArgs::new();
    args.set("user", safe_user.as_str());
    args.set("guild", safe_guild.as_str());

    let title =
        sanitize_card_copy(&translator.translate(locale, "greeting-goodbye-title", Some(&args))?);
    let body =
        sanitize_card_copy(&translator.translate(locale, "greeting-goodbye-body", Some(&args))?);

    Ok(card_shell(
        CardTone::Goodbye,
        LOGO_IMAGE_KEY,
        brand,
        &safe_guild,
        vec![
            Node::text(title).with_class_name("title-text"),
            Node::text(body).with_class_name("body-text"),
        ],
        Node::container([Node::text(safe_user).with_class_name("metric-pill")])
            .with_class_name("metric-row"),
    ))
}

#[allow(clippy::too_many_arguments)]
fn build_rank_node(
    locale: Locale,
    translator: &Translator,
    brand: &str,
    username: &str,
    level: u32,
    xp: u64,
    rank: Option<u32>,
    coins: u64,
    base_xp: u64,
) -> Result<Node, RenderError> {
    let safe_user = sanitize_display_text(username, MAX_USERNAME_CHARS);
    let progress_pct = xp_progress_percent(level, xp, base_xp);

    let (headline, subtitle, badge) = if let Some(position) = rank {
        let mut args = FluentArgs::new();
        args.set("user", safe_user.as_str());
        args.set("rank", position);
        args.set("level", level);
        args.set("xp", xp);
        args.set("coins", coins);

        let full = translator.translate(locale, "economy-rank-card", Some(&args))?;
        (
            safe_user.clone(),
            sanitize_card_copy(&full),
            format!("#{position}"),
        )
    } else {
        let mut args = FluentArgs::new();
        args.set("user", safe_user.as_str());
        let unranked = sanitize_card_copy(&translator.translate(
            locale,
            "economy-rank-unranked",
            Some(&args),
        )?);
        (safe_user.clone(), unranked, format!("LV {level}"))
    };

    let metrics = Node::container([
        Node::text(format!("LV {level}")).with_class_name("metric-pill"),
        Node::text(format!("{xp} XP")).with_class_name("metric-pill"),
        Node::text(format!("✨ {coins}")).with_class_name("metric-pill"),
    ])
    .with_class_name("metric-row");
    let footer = Node::container([metrics, progress_bar(progress_pct, "progress-fill")])
        .with_class_name("rank-footer");

    Ok(card_shell(
        CardTone::Nebula,
        LOGO_IMAGE_KEY,
        brand,
        &badge,
        vec![
            Node::text(headline).with_class_name("title-text"),
            Node::text(subtitle).with_class_name("body-text"),
        ],
        footer,
    ))
}

fn build_banana_node(
    locale: Locale,
    translator: &Translator,
    brand: &str,
    username: &str,
    asset_filename: &str,
    length_cm: u16,
    is_dorada: bool,
) -> Result<Node, RenderError> {
    let safe_user = sanitize_display_text(username, MAX_USERNAME_CHARS);
    let image_key = banana_image_key(asset_filename, is_dorada);

    let mut args = FluentArgs::new();
    args.set("user", safe_user.as_str());
    args.set("length", length_cm);

    let key = if is_dorada {
        "banana-dorada"
    } else {
        "banana-normal"
    };
    let description = sanitize_card_copy(&translator.translate(locale, key, Some(&args))?);
    let badge = if is_dorada {
        format!("🌟 1% · {length_cm} cm")
    } else {
        format!("{length_cm} cm")
    };
    let tone = if is_dorada {
        CardTone::Dorada
    } else {
        CardTone::Nebula
    };
    let title_class = if is_dorada {
        "title-text title-text--dorada"
    } else {
        "title-text"
    };
    let fill_class = if is_dorada {
        "progress-fill progress-fill--dorada"
    } else {
        "progress-fill"
    };
    let meter_pct = ((f32::from(length_cm) / 30.0) * 100.0).clamp(16.0, 100.0);
    let footer = progress_bar(meter_pct, fill_class);

    Ok(card_shell(
        tone,
        image_key,
        brand,
        &badge,
        vec![
            Node::text(safe_user).with_class_name(title_class),
            Node::text(description).with_class_name("body-text"),
        ],
        footer,
    ))
}

#[derive(Clone, Copy)]
enum CardTone {
    Nebula,
    Goodbye,
    Dorada,
}

fn card_shell(
    tone: CardTone,
    image_key: &str,
    brand: &str,
    badge: &str,
    hero_children: Vec<Node>,
    footer: Node,
) -> Node {
    let (root_cls, frame_cls, halo_cls, pill_cls, dot_cls, brand_cls, badge_cls) = match tone {
        CardTone::Nebula => (
            "card-root",
            "card-frame",
            "emblem-halo",
            "brand-pill",
            "beacon-dot",
            "brand-label",
            "badge-chip",
        ),
        CardTone::Goodbye => (
            "card-root card-root--goodbye",
            "card-frame card-frame--goodbye",
            "emblem-halo emblem-halo--goodbye",
            "brand-pill",
            "beacon-dot beacon-dot--goodbye",
            "brand-label",
            "badge-chip",
        ),
        CardTone::Dorada => (
            "card-root card-root--dorada",
            "card-frame card-frame--dorada",
            "emblem-halo emblem-halo--dorada",
            "brand-pill brand-pill--dorada",
            "beacon-dot beacon-dot--dorada",
            "brand-label brand-label--dorada",
            "badge-chip badge-chip--dorada",
        ),
    };

    let emblem = Node::container([
        Node::container([]).with_class_name(halo_cls),
        Node::image(image_key).with_class_name("emblem-img"),
    ])
    .with_class_name("emblem-stage");

    let header = Node::container([
        Node::container([
            Node::container([]).with_class_name(dot_cls),
            Node::text(brand.to_ascii_uppercase()).with_class_name(brand_cls),
        ])
        .with_class_name(pill_cls),
        Node::text(badge).with_class_name(badge_cls),
    ])
    .with_class_name("header-row");

    let hero = Node::container(hero_children).with_class_name("hero-block");
    let content = Node::container([header, hero, footer]).with_class_name("content-col");
    let frame = Node::container([emblem, content]).with_class_name(frame_cls);

    Node::container([frame]).with_class_name(root_cls)
}

fn progress_bar(percent: f32, fill_class: &str) -> Node {
    Node::container([
        Node::container([])
            .with_class_name(fill_class)
            .with_style(Style::default().width(percent.percent())),
        Node::container([]).with_class_name("progress-shimmer"),
    ])
    .with_class_name("progress-track")
}

/// Strips Discord bold delimiters (`**`) and variation selector `\u{FE0F}` (not present
/// in `Twemoji.Mozilla.ttf` cmap) so rendered Takumi cards stay glyph-clean.
fn sanitize_card_copy(text: &str) -> String {
    text.replace("**", "").replace('\u{FE0F}', "")
}

/// Computes visual level progress in `8.0..=100.0` percent using the guild's `base_xp`.
fn xp_progress_percent(level: u32, xp: u64, base_xp: u64) -> f32 {
    nebulosa_domain::xp_progress_percent(level, xp, base_xp)
}
