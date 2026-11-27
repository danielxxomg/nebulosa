//! Supported product locales and BCP-47 / Discord locale normalization.

use std::fmt;
use std::str::FromStr;

use crate::DomainError;

/// Supported product locales with 100% parity across Fluent bundles and cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Locale {
    /// Spanish (`es`).
    #[default]
    Es,
    /// English (`en`).
    En,
    /// Japanese (`ja`).
    Ja,
    /// Simplified Chinese (`zh-CN`).
    ZhCn,
}

impl Locale {
    /// Complete ordered list of all supported product locales.
    pub const ALL: [Self; 4] = [Self::Es, Self::En, Self::Ja, Self::ZhCn];

    /// Returns the canonical BCP-47 language tag for this locale.
    #[must_use]
    pub const fn as_tag(self) -> &'static str {
        match self {
            Self::Es => "es",
            Self::En => "en",
            Self::Ja => "ja",
            Self::ZhCn => "zh-CN",
        }
    }

    /// Parses a BCP-47 or Discord locale tag case-insensitively into a supported [`Locale`].
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::UnsupportedLocale`] if `tag` does not map to
    /// `es`, `en`, `ja`, or `zh-CN`.
    pub fn from_discord_tag(tag: &str) -> Result<Self, DomainError> {
        let normalized = tag.trim().to_ascii_lowercase().replace('_', "-");
        match normalized.as_str() {
            "es" | "es-es" | "es-419" => Ok(Self::Es),
            "en" | "en-us" | "en-gb" => Ok(Self::En),
            "ja" | "ja-jp" => Ok(Self::Ja),
            "zh" | "zh-cn" | "zh-tw" | "zh-hk" | "zh-hans" | "zh-hant" => Ok(Self::ZhCn),
            _ => Err(DomainError::UnsupportedLocale(tag.to_owned())),
        }
    }

    /// Alias for [`Locale::from_discord_tag`].
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::UnsupportedLocale`] if `tag` is unsupported.
    pub fn from_tag(tag: &str) -> Result<Self, DomainError> {
        Self::from_discord_tag(tag)
    }
}

impl fmt::Display for Locale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_tag())
    }
}

impl FromStr for Locale {
    type Err = DomainError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_discord_tag(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discord_tags_normalize_case_insensitively() -> Result<(), DomainError> {
        let cases = [
            ("es", Locale::Es),
            ("es-ES", Locale::Es),
            ("ES-419", Locale::Es),
            ("en", Locale::En),
            ("en-US", Locale::En),
            ("en-gb", Locale::En),
            ("ja", Locale::Ja),
            ("JA-jp", Locale::Ja),
            ("zh-CN", Locale::ZhCn),
            ("zh-tw", Locale::ZhCn),
            ("ZH_CN", Locale::ZhCn),
        ];

        for (tag, expected) in cases {
            assert_eq!(Locale::from_discord_tag(tag)?, expected);
            assert_eq!(Locale::from_tag(tag)?, expected);
        }

        assert!(matches!(
            Locale::from_discord_tag("fr"),
            Err(DomainError::UnsupportedLocale(_))
        ));
        assert!(matches!(
            Locale::from_discord_tag(""),
            Err(DomainError::UnsupportedLocale(_))
        ));
        assert_eq!(Locale::ALL.len(), 4);
        Ok(())
    }
}
