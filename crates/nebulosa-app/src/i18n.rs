//! Fluent localization bundles (`es`, `en`, `ja`, `zh-CN`) with isolating disabled
//! and strict 100% key parity checks.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use fluent::concurrent::FluentBundle;
use fluent::{FluentArgs, FluentResource};
use nebulosa_domain::Locale;
use unic_langid::LanguageIdentifier;

use crate::AppError;

const ES_FTL: &str = include_str!("../../../locales/es/main.ftl");
const EN_FTL: &str = include_str!("../../../locales/en/main.ftl");
const JA_FTL: &str = include_str!("../../../locales/ja/main.ftl");
const ZH_CN_FTL: &str = include_str!("../../../locales/zh-CN/main.ftl");

/// Builds a concurrent [`FluentBundle`] with Unicode directional isolating disabled
/// so Discord markdown and Takumi text layout are never corrupted by FSI/PDI marks.
///
/// # Errors
///
/// Returns [`AppError::I18n`] if the language identifier, FTL syntax, or bundle
/// registration fails.
pub fn build_fluent_bundle(
    locale: Locale,
    ftl_source: &str,
) -> Result<FluentBundle<FluentResource>, AppError> {
    let langid: LanguageIdentifier = locale
        .as_tag()
        .parse()
        .map_err(|err| AppError::I18n(format!("invalid langid: {err}")))?;
    let resource = FluentResource::try_new(ftl_source.to_owned())
        .map_err(|(_, errs)| AppError::I18n(format!("invalid ftl resource: {errs:?}")))?;
    let mut bundle = FluentBundle::new_concurrent(vec![langid]);
    bundle.set_use_isolating(false);
    bundle
        .add_resource(resource)
        .map_err(|errs| AppError::I18n(format!("failed to register ftl resource: {errs:?}")))?;
    Ok(bundle)
}

/// Multi-locale Fluent translator enforcing 100% key parity across `es`, `en`, `ja`, and `zh-CN`.
pub struct Translator {
    bundles: BTreeMap<Locale, FluentBundle<FluentResource>>,
    keys: BTreeMap<Locale, BTreeSet<String>>,
}

impl fmt::Debug for Translator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Translator")
            .field("locales", &self.bundles.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl Translator {
    /// Compiles and validates all 4 embedded `.ftl` bundles.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::I18n`] if any FTL file fails parsing.
    pub fn new() -> Result<Self, AppError> {
        Self::from_sources([
            (Locale::Es, ES_FTL),
            (Locale::En, EN_FTL),
            (Locale::Ja, JA_FTL),
            (Locale::ZhCn, ZH_CN_FTL),
        ])
    }

    /// Builds a [`Translator`] from explicit `(Locale, ftl_source)` pairs.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::I18n`] if any source fails parsing.
    pub fn from_sources(sources: [(Locale, &str); 4]) -> Result<Self, AppError> {
        let mut bundles = BTreeMap::new();
        let mut keys = BTreeMap::new();

        for (locale, source) in sources {
            let bundle = build_fluent_bundle(locale, source)?;
            let extracted = extract_ftl_keys(source);
            bundles.insert(locale, bundle);
            keys.insert(locale, extracted);
        }

        Ok(Self { bundles, keys })
    }

    /// Translates `key` in `locale` with optional `args`, guaranteeing zero directional isolate marks.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::I18n`] if `key` is missing or formatting produces errors.
    pub fn translate(
        &self,
        locale: Locale,
        key: &str,
        args: Option<&FluentArgs<'_>>,
    ) -> Result<String, AppError> {
        let bundle = self
            .bundles
            .get(&locale)
            .ok_or_else(|| AppError::I18n(format!("missing bundle for locale {locale}")))?;
        let msg = bundle
            .get_message(key)
            .ok_or_else(|| AppError::I18n(format!("missing message key '{key}' in {locale}")))?;
        let pattern = msg
            .value()
            .ok_or_else(|| AppError::I18n(format!("message '{key}' in {locale} has no value")))?;
        let mut errors = Vec::new();
        let rendered = bundle.format_pattern(pattern, args, &mut errors);
        if !errors.is_empty() {
            return Err(AppError::I18n(format!(
                "formatting errors for '{key}' in {locale}: {errors:?}"
            )));
        }
        Ok(rendered.into_owned())
    }

    /// Formats every message in `locale` with representative sample values for glyph checks.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::I18n`] if any message fails formatting.
    pub fn all_message_texts(&self, locale: Locale) -> Result<Vec<(String, String)>, AppError> {
        let keys = self
            .keys
            .get(&locale)
            .ok_or_else(|| AppError::I18n(format!("missing key index for locale {locale}")))?;
        let args = sample_args();
        let mut out = Vec::with_capacity(keys.len());
        for key in keys {
            let text = self.translate(locale, key, Some(&args))?;
            out.push((key.clone(), text));
        }
        Ok(out)
    }

    /// Verifies 100% message key parity across all 4 locales and checks that formatting
    /// produces zero errors and zero `\u{2068}`/`\u{2069}` directional isolate glyphs.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::I18n`] listing missing or mismatched keys or formatting errors.
    pub fn verify_key_parity(&self) -> Result<(), AppError> {
        let baseline = self
            .keys
            .get(&Locale::Es)
            .ok_or_else(|| AppError::I18n("missing baseline locale es".to_owned()))?;

        for locale in Locale::ALL {
            let current = self
                .keys
                .get(&locale)
                .ok_or_else(|| AppError::I18n(format!("missing locale {locale}")))?;
            let missing: Vec<&str> = baseline.difference(current).map(String::as_str).collect();
            let extra: Vec<&str> = current.difference(baseline).map(String::as_str).collect();
            if !missing.is_empty() || !extra.is_empty() {
                return Err(AppError::I18n(format!(
                    "locale {locale} key parity mismatch (missing: {missing:?}, extra: {extra:?})"
                )));
            }

            for (key, rendered) in self.all_message_texts(locale)? {
                if rendered.contains('\u{2068}') || rendered.contains('\u{2069}') {
                    return Err(AppError::I18n(format!(
                        "directional isolate glyph leaked in {locale}/{key}"
                    )));
                }
            }
        }
        Ok(())
    }

    /// Returns the sorted set of message keys registered for `locale`.
    #[must_use]
    pub fn keys_for_locale(&self, locale: Locale) -> Option<&BTreeSet<String>> {
        self.keys.get(&locale)
    }
}

fn extract_ftl_keys(source: &str) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    for line in source.lines() {
        if line.starts_with(char::is_whitespace) || line.starts_with('#') {
            continue;
        }
        if let Some((lhs, _)) = line.split_once('=') {
            let key = lhs.trim();
            if !key.is_empty() && !key.starts_with('-') {
                keys.insert(key.to_owned());
            }
        }
    }
    keys
}

fn sample_args() -> FluentArgs<'static> {
    let mut args = FluentArgs::new();
    args.set("user", "NebulosaUser");
    args.set("guild", "NebulaServer");
    args.set("count", 3);
    args.set("locale", "es");
    args.set("reason", "Spam");
    args.set("duration", "1h");
    args.set("action", "mute");
    args.set("ticket", 42);
    args.set("category", "Support");
    args.set("parent", 7);
    args.set("coins", 150);
    args.set("streak", 3);
    args.set("bonus", 20);
    args.set("balance", 500);
    args.set("level", 5);
    args.set("xp", 1200);
    args.set("rank", 1);
    args.set("sort", "xp");
    args.set("page", 1);
    args.set("length", 24);
    args.set("permission", "tickets.manage");
    args.set("policy", "admin_or_manage");
    args.set("missing", "MANAGE_ROLES");
    args.set("command", "setup");
    args.set("kind", "welcome");
    args.set("channel", "#general");
    args.set("moderator", "NebulosaMod");
    args.set("sides", 20);
    args.set("result", 18);
    args.set("answer", "Cosmic alignment says yes");
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translator_enforces_four_locale_parity_and_zero_isolates() -> Result<(), AppError> {
        let translator = Translator::new()?;
        translator.verify_key_parity()?;

        for locale in Locale::ALL {
            let texts = translator.all_message_texts(locale)?;
            assert_ne!(texts, Vec::<(String, String)>::new());
            for (key, rendered) in texts {
                assert!(
                    !rendered.contains('\u{2068}') && !rendered.contains('\u{2069}'),
                    "isolate glyph leaked in {locale}/{key}: {rendered}"
                );
            }
        }

        let mut args = FluentArgs::new();
        args.set("user", "Nebulosa");
        args.set("guild", "Nebula");
        let rendered = translator.translate(Locale::Es, "greeting-welcome-body", Some(&args))?;
        assert!(rendered.contains("**Nebula**"));
        assert!(!rendered.contains('\u{2068}'));
        assert!(!rendered.contains('\u{2069}'));

        let skewed = Translator::from_sources([
            (Locale::Es, "brand-name = Nebulosa\nextra-key = Solo ES"),
            (Locale::En, "brand-name = Nebulosa"),
            (Locale::Ja, "brand-name = Nebulosa"),
            (Locale::ZhCn, "brand-name = Nebulosa"),
        ])?;
        assert!(skewed.verify_key_parity().is_err());
        Ok(())
    }
}
