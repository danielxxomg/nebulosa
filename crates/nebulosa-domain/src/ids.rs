//! Strongly-typed Discord and domain snowflake identifiers.

use std::fmt;
use std::num::NonZeroU64;
use std::str::FromStr;

use crate::DomainError;

macro_rules! define_snowflake_id {
    ($name:ident, $doc:literal, $kind:literal) => {
        #[doc = $doc]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(NonZeroU64);

        impl $name {
            /// Wraps a non-zero snowflake identifier.
            ///
            /// # Errors
            ///
            /// Returns [`DomainError::InvalidSnowflake`] when `raw` is `0`.
            pub const fn new(raw: u64) -> Result<Self, DomainError> {
                match NonZeroU64::new(raw) {
                    Some(nz) => Ok(Self(nz)),
                    None => Err(DomainError::InvalidSnowflake { kind: $kind }),
                }
            }

            /// Wraps an already validated [`NonZeroU64`].
            #[must_use]
            pub const fn from_non_zero(raw: NonZeroU64) -> Self {
                Self(raw)
            }

            /// Returns the underlying `u64` snowflake value.
            #[must_use]
            pub const fn get(self) -> u64 {
                self.0.get()
            }

            /// Returns the underlying [`NonZeroU64`].
            #[must_use]
            pub const fn as_non_zero(self) -> NonZeroU64 {
                self.0
            }

            /// Losslessly bitcasts the `u64` snowflake into a signed `i64` for
            /// `Turso` and `Postgres` storage parity.
            #[must_use]
            pub const fn to_db_i64(self) -> i64 {
                self.0.get().cast_signed()
            }

            /// Reconstructs a snowflake identifier from a signed `i64` database value.
            ///
            /// # Errors
            ///
            /// Returns [`DomainError::InvalidSnowflake`] when the bitcast `u64` is `0`.
            pub const fn from_db_i64(raw: i64) -> Result<Self, DomainError> {
                Self::new(raw.cast_unsigned())
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0.get())
            }
        }

        impl FromStr for $name {
            type Err = DomainError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                let raw = s
                    .trim()
                    .parse::<u64>()
                    .map_err(|_| DomainError::InvalidSnowflake { kind: $kind })?;
                Self::new(raw)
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
define_snowflake_id!(
    MessageId,
    "Discord message snowflake identifier.",
    "message"
);
define_snowflake_id!(CategoryId, "Ticket category identifier.", "category");
define_snowflake_id!(TicketId, "Support ticket identifier.", "ticket");
define_snowflake_id!(
    InfractionId,
    "Moderation infraction identifier.",
    "infraction"
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snowflake_ids_reject_zero_and_roundtrip_high_bit_db_i64() -> Result<(), DomainError> {
        assert!(matches!(
            GuildId::new(0),
            Err(DomainError::InvalidSnowflake { kind: "guild" })
        ));
        assert!(matches!(
            UserId::from_db_i64(0),
            Err(DomainError::InvalidSnowflake { kind: "user" })
        ));
        assert!(matches!(
            "0".parse::<ChannelId>(),
            Err(DomainError::InvalidSnowflake { kind: "channel" })
        ));
        assert!(matches!(
            "not-a-number".parse::<RoleId>(),
            Err(DomainError::InvalidSnowflake { kind: "role" })
        ));

        for raw in [1_u64, 42, 1_234_567_890_123_456_789, 1_u64 << 63, u64::MAX] {
            let gid = GuildId::new(raw)?;
            assert_eq!(gid.get(), raw);
            assert_eq!(gid.as_non_zero().get(), raw);
            let db_val = gid.to_db_i64();
            assert_eq!(GuildId::from_db_i64(db_val)?, gid);
        }

        assert_eq!(GuildId::new(u64::MAX)?.to_db_i64(), -1_i64);
        assert_eq!(GuildId::from_db_i64(-1_i64)?.get(), u64::MAX);
        assert_eq!(ChannelId::new(7)?.get(), 7);
        assert_eq!(RoleId::new(9)?.get(), 9);
        assert_eq!(MessageId::new(11)?.get(), 11);
        assert_eq!(CategoryId::new(13)?.get(), 13);
        assert_eq!(TicketId::new(15)?.get(), 15);
        assert_eq!(InfractionId::new(17)?.get(), 17);
        assert_eq!("987654321".parse::<UserId>()?.get(), 987_654_321);
        Ok(())
    }
}
