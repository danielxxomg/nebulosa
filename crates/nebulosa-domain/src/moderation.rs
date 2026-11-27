//! Moderation infractions and unified active-state lifecycle invariants.

use crate::{DomainError, GuildId, InfractionId, UserId};

/// Type of moderation sanction recorded for a guild member.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InfractionKind {
    /// Formal warning.
    Warn,
    /// Discord timeout / mute.
    Mute,
    /// Guild kick.
    Kick,
    /// Permanent guild ban.
    Ban,
    /// Temporary guild ban with expiration timestamp.
    Tempban,
}

/// Persisted moderation infraction record with unified `active` semantics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Infraction {
    /// Unique infraction ID.
    pub id: InfractionId,
    /// Owning guild ID.
    pub guild_id: GuildId,
    /// Sanctioned user ID.
    pub target_user_id: UserId,
    /// Moderator user ID.
    pub moderator_id: UserId,
    /// Sanction kind.
    pub kind: InfractionKind,
    /// Moderation reason.
    pub reason: String,
    /// Whether the sanction is currently active (`false` for instantaneous `Kick` or revoked/expired rows).
    pub active: bool,
    /// Duration in seconds for timed sanctions (`Mute`, `Tempban`).
    pub duration_secs: Option<u64>,
    /// Expiration timestamp (UTC epoch ms) for timed sanctions.
    pub expires_at_epoch_ms: Option<i64>,
    /// Creation timestamp (UTC epoch ms).
    pub created_at_epoch_ms: i64,
    /// Revocation timestamp (UTC epoch ms) when deactivated early.
    pub revoked_at_epoch_ms: Option<i64>,
    /// Moderator who revoked/ended the sanction, if applicable.
    pub revoked_by: Option<UserId>,
}

impl Infraction {
    /// Constructs a new validated [`Infraction`] with unified `active` invariants.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::Validation`] if timed sanctions lack positive duration,
    /// non-timed sanctions supply a duration, or required reasons are blank.
    #[allow(clippy::too_many_arguments)]
    pub fn issue(
        id: InfractionId,
        guild_id: GuildId,
        target_user_id: UserId,
        moderator_id: UserId,
        kind: InfractionKind,
        reason: impl Into<String>,
        duration_secs: Option<u64>,
        now_ms: i64,
    ) -> Result<Self, DomainError> {
        let reason = reason.into().trim().to_owned();
        if matches!(
            kind,
            InfractionKind::Warn | InfractionKind::Kick | InfractionKind::Ban
        ) && reason.is_empty()
        {
            return Err(DomainError::Validation(
                "reason cannot be empty for warn, kick, or ban".to_owned(),
            ));
        }

        let (active, expires_at_epoch_ms) = match kind {
            InfractionKind::Mute | InfractionKind::Tempban => {
                let Some(secs) = duration_secs.filter(|s| *s > 0) else {
                    return Err(DomainError::Validation(
                        "mute and tempban require a positive duration".to_owned(),
                    ));
                };
                let duration_ms = i64::try_from(secs).map_or(i64::MAX, |s| s.saturating_mul(1_000));
                (true, Some(now_ms.saturating_add(duration_ms)))
            }
            InfractionKind::Warn | InfractionKind::Ban => {
                if duration_secs.is_some() {
                    return Err(DomainError::Validation(
                        "warn and permanent ban must not carry duration_secs".to_owned(),
                    ));
                }
                (true, None)
            }
            InfractionKind::Kick => {
                if duration_secs.is_some() {
                    return Err(DomainError::Validation(
                        "kick must not carry duration_secs".to_owned(),
                    ));
                }
                (false, None)
            }
        };

        Ok(Self {
            id,
            guild_id,
            target_user_id,
            moderator_id,
            kind,
            reason,
            active,
            duration_secs,
            expires_at_epoch_ms,
            created_at_epoch_ms: now_ms,
            revoked_at_epoch_ms: None,
            revoked_by: None,
        })
    }

    /// Deactivates this infraction cleanly (used by `unwarn`, `unmute`, `unban`, and expiry).
    pub const fn deactivate(&mut self, actor_id: Option<UserId>, now_ms: i64) {
        self.active = false;
        self.revoked_at_epoch_ms = Some(now_ms);
        self.revoked_by = actor_id;
    }

    /// Returns `true` when an active timed infraction has reached `now_ms`.
    #[must_use]
    pub const fn is_expired_at(&self, now_ms: i64) -> bool {
        if !self.active {
            return false;
        }
        match self.expires_at_epoch_ms {
            Some(exp) => now_ms >= exp,
            None => false,
        }
    }
}

/// Deactivates the most recent active `Warn` for `target_user_id` and returns its ID.
///
/// # Errors
///
/// Returns [`DomainError::Validation`] if no active warning exists for `target_user_id`.
pub fn deactivate_latest_active_warn(
    infractions: &mut [Infraction],
    target_user_id: UserId,
    moderator_id: UserId,
    now_ms: i64,
) -> Result<InfractionId, DomainError> {
    let latest_idx = infractions
        .iter()
        .enumerate()
        .filter(|(_, inf)| {
            inf.active && inf.kind == InfractionKind::Warn && inf.target_user_id == target_user_id
        })
        .max_by_key(|(_, inf)| (inf.created_at_epoch_ms, inf.id))
        .map(|(idx, _)| idx);

    let Some(idx) = latest_idx else {
        return Err(DomainError::Validation(
            "no active warnings found for target member".to_owned(),
        ));
    };
    infractions[idx].deactivate(Some(moderator_id), now_ms);
    Ok(infractions[idx].id)
}

/// Deactivates all active infractions matching any kind in `kinds` for `target_user_id`.
pub fn deactivate_active_by_kinds(
    infractions: &mut [Infraction],
    target_user_id: UserId,
    kinds: &[InfractionKind],
    moderator_id: UserId,
    now_ms: i64,
) -> Vec<InfractionId> {
    let mut deactivated = Vec::new();
    for inf in infractions.iter_mut() {
        if inf.active && inf.target_user_id == target_user_id && kinds.contains(&inf.kind) {
            inf.deactivate(Some(moderator_id), now_ms);
            deactivated.push(inf.id);
        }
    }
    deactivated
}

/// Deactivates all active `Mute` rows for `target_user_id` and returns their IDs.
pub fn deactivate_active_mutes(
    infractions: &mut [Infraction],
    target_user_id: UserId,
    moderator_id: UserId,
    now_ms: i64,
) -> Vec<InfractionId> {
    deactivate_active_by_kinds(
        infractions,
        target_user_id,
        &[InfractionKind::Mute],
        moderator_id,
        now_ms,
    )
}

/// Deactivates all active `Ban` and `Tempban` rows for `target_user_id` and returns their IDs.
pub fn deactivate_active_bans(
    infractions: &mut [Infraction],
    target_user_id: UserId,
    moderator_id: UserId,
    now_ms: i64,
) -> Vec<InfractionId> {
    deactivate_active_by_kinds(
        infractions,
        target_user_id,
        &[InfractionKind::Ban, InfractionKind::Tempban],
        moderator_id,
        now_ms,
    )
}

/// Counts currently active warnings for `target_user_id`.
#[must_use]
pub fn active_warn_count(infractions: &[Infraction], target_user_id: UserId) -> u32 {
    let count = infractions
        .iter()
        .filter(|inf| {
            inf.active && inf.kind == InfractionKind::Warn && inf.target_user_id == target_user_id
        })
        .count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unmute_and_unwarn_enforce_unified_active_invariant() -> Result<(), DomainError> {
        let gid = GuildId::new(1)?;
        let target = UserId::new(2)?;
        let mod_id = UserId::new(3)?;

        let w1 = Infraction::issue(
            InfractionId::new(10)?,
            gid,
            target,
            mod_id,
            InfractionKind::Warn,
            "spam",
            None,
            1_000,
        )?;
        let w2 = Infraction::issue(
            InfractionId::new(11)?,
            gid,
            target,
            mod_id,
            InfractionKind::Warn,
            "flood",
            None,
            2_000,
        )?;
        let mute = Infraction::issue(
            InfractionId::new(12)?,
            gid,
            target,
            mod_id,
            InfractionKind::Mute,
            "timeout",
            Some(3_600),
            3_000,
        )?;
        let kick = Infraction::issue(
            InfractionId::new(13)?,
            gid,
            target,
            mod_id,
            InfractionKind::Kick,
            "bye",
            None,
            4_000,
        )?;

        assert!(w1.active);
        assert!(mute.active);
        assert_eq!(mute.expires_at_epoch_ms, Some(3_000 + 3_600_000));
        assert!(mute.is_expired_at(3_000 + 3_600_000));
        assert!(!mute.is_expired_at(3_000 + 3_599_999));
        assert!(!kick.active);

        let mut rows = vec![w1, w2, mute, kick];
        assert_eq!(active_warn_count(&rows, target), 2);

        let deactivated_warn = deactivate_latest_active_warn(&mut rows, target, mod_id, 5_000)?;
        assert_eq!(deactivated_warn.get(), 11);
        assert_eq!(active_warn_count(&rows, target), 1);

        let deactivated_mutes = deactivate_active_mutes(&mut rows, target, mod_id, 6_000);
        assert_eq!(deactivated_mutes, vec![InfractionId::new(12)?]);
        assert!(!rows[2].active);
        assert_eq!(rows[2].revoked_by, Some(mod_id));

        assert!(
            Infraction::issue(
                InfractionId::new(14)?,
                gid,
                target,
                mod_id,
                InfractionKind::Tempban,
                "",
                Some(0),
                7_000,
            )
            .is_err()
        );
        Ok(())
    }
}
