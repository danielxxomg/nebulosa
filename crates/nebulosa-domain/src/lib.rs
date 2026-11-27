//! Pure domain primitives, identifiers, locales, and errors for Nebulosa.

use std::fmt;
use thiserror::Error;

/// Supported product locales with 100% parity across Fluent bundles and cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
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

    /// Parses a BCP-47 or Discord locale string into a supported [`Locale`].
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::UnsupportedLocale`] if `tag` is not one of
    /// `es`, `en`, `ja`, or `zh-CN`.
    pub fn from_tag(tag: &str) -> Result<Self, DomainError> {
        let normalized = tag.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "es" | "es-es" | "es-419" => Ok(Self::Es),
            "en" | "en-us" | "en-gb" => Ok(Self::En),
            "ja" => Ok(Self::Ja),
            "zh-cn" | "zh_cn" | "zh" => Ok(Self::ZhCn),
            _ => Err(DomainError::UnsupportedLocale(tag.to_owned())),
        }
    }
}

impl fmt::Display for Locale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_tag())
    }
}

macro_rules! define_snowflake_id {
    ($name:ident, $doc:literal, $kind:literal) => {
        #[doc = $doc]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(u64);

        impl $name {
            /// Wraps a non-zero Discord snowflake identifier.
            ///
            /// # Errors
            ///
            /// Returns [`DomainError::InvalidSnowflake`] when `raw` is `0`.
            pub const fn new(raw: u64) -> Result<Self, DomainError> {
                if raw == 0 {
                    return Err(DomainError::InvalidSnowflake { kind: $kind });
                }
                Ok(Self(raw))
            }

            /// Returns the underlying `u64` snowflake value.
            #[must_use]
            pub const fn get(self) -> u64 {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

define_snowflake_id!(
    GuildId,
    "Discord guild (server) snowflake identifier.",
    "guild"
);
define_snowflake_id!(UserId, "Discord user snowflake identifier.", "user");
define_snowflake_id!(
    ChannelId,
    "Discord channel snowflake identifier.",
    "channel"
);
define_snowflake_id!(RoleId, "Discord role snowflake identifier.", "role");

/// Pure domain validation and invariant failures.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum DomainError {
    /// Requested locale is outside the 4 supported product languages.
    #[error("unsupported locale: {0}")]
    UnsupportedLocale(String),
    /// A Discord snowflake ID was zero or otherwise invalid.
    #[error("invalid {kind} snowflake: must be non-zero")]
    InvalidSnowflake {
        /// Identifier kind (`guild`, `user`, `channel`, or `role`).
        kind: &'static str,
    },
    /// Caller lacks the required domain permission key.
    #[error("permission denied: {0}")]
    PermissionDenied(&'static str),
    /// Generic domain rule violation.
    #[error("validation error: {0}")]
    Validation(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_roundtrip_and_snowflakes_enforce_invariants() -> Result<(), DomainError> {
        for (input, expected) in [
            ("es", Locale::Es),
            ("en-US", Locale::En),
            ("ja", Locale::Ja),
            ("zh-CN", Locale::ZhCn),
        ] {
            let parsed = Locale::from_tag(input)?;
            assert_eq!(parsed, expected);
            assert!(!parsed.as_tag().is_empty());
        }

        assert!(matches!(
            Locale::from_tag("fr"),
            Err(DomainError::UnsupportedLocale(_))
        ));
        assert!(matches!(
            GuildId::new(0),
            Err(DomainError::InvalidSnowflake { kind: "guild" })
        ));
        assert_eq!(UserId::new(42)?.get(), 42);
        assert_eq!(ChannelId::new(7)?.get(), 7);
        assert_eq!(RoleId::new(9)?.get(), 9);
        Ok(())
    }
}
