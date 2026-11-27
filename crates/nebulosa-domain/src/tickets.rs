//! Support ticket domain state machine, intake fields, notes, and timers.

use std::collections::BTreeSet;

use crate::config::TicketConfig;
use crate::{CategoryId, ChannelId, DomainError, GuildId, TicketId, UserId};

/// Maximum custom fields allowed alongside subject & description in Discord's 5-input modal.
pub const MAX_CUSTOM_FIELDS: usize = 3;
/// Maximum internal notes permitted per ticket.
pub const MAX_NOTES_PER_TICKET: usize = 50;
/// Maximum subticket nesting depth (`root = 0`, `child = 1`, `grandchild = 2`).
pub const MAX_SUBTICKET_DEPTH: u8 = 2;
/// Discord modal label character cap.
pub const MODAL_LABEL_MAX_LEN: usize = 45;
/// Discord modal placeholder character cap.
pub const MODAL_PLACEHOLDER_MAX_LEN: usize = 100;
/// Discord modal text input length cap.
pub const MODAL_VALUE_MAX_LEN: u16 = 4000;

/// Lifecycle state of a support ticket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TicketStatus {
    /// Waiting for staff claim.
    Open,
    /// Assigned to a staff member.
    Claimed,
    /// Closed and archived.
    Closed,
}

/// Visual input style for a custom intake modal field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CustomFieldStyle {
    /// Single-line input.
    #[default]
    Short,
    /// Multi-line paragraph input.
    Paragraph,
}

/// Validated custom field definition attached to a [`TicketCategory`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomFieldDef {
    /// Machine key identifier.
    pub key: String,
    /// User-visible modal label (`1..=45` chars).
    pub label: String,
    /// Optional placeholder hint (`<= 100` chars).
    pub placeholder: Option<String>,
    /// Whether the field must be filled before ticket creation.
    pub required: bool,
    /// Minimum input length (`0..=4000`).
    pub min_length: u16,
    /// Maximum input length (`1..=4000`, `>= min_length`).
    pub max_length: u16,
    /// Input box style.
    pub style: CustomFieldStyle,
}

impl CustomFieldDef {
    /// Constructs and validates a [`CustomFieldDef`] against Discord modal bounds.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::Validation`] if key/label/placeholder/length bounds fail.
    pub fn new(
        key: impl Into<String>,
        label: impl Into<String>,
        placeholder: Option<String>,
        required: bool,
        min_length: u16,
        max_length: u16,
        style: CustomFieldStyle,
    ) -> Result<Self, DomainError> {
        let key = key.into().trim().to_owned();
        let label = label.into().trim().to_owned();
        if key.is_empty() || key.len() > 64 {
            return Err(DomainError::Validation(
                "custom field key must be 1..=64 characters".to_owned(),
            ));
        }
        let label_len = label.chars().count();
        if label_len == 0 || label_len > MODAL_LABEL_MAX_LEN {
            return Err(DomainError::Validation(format!(
                "custom field label must be 1..={MODAL_LABEL_MAX_LEN} characters"
            )));
        }

        let placeholder = match placeholder {
            Some(raw) => {
                let trimmed = raw.trim().to_owned();
                if trimmed.is_empty() {
                    None
                } else if trimmed.chars().count() > MODAL_PLACEHOLDER_MAX_LEN {
                    return Err(DomainError::Validation(format!(
                        "custom field placeholder must be <= {MODAL_PLACEHOLDER_MAX_LEN} characters"
                    )));
                } else {
                    Some(trimmed)
                }
            }
            None => None,
        };

        if max_length == 0 || max_length > MODAL_VALUE_MAX_LEN {
            return Err(DomainError::Validation(format!(
                "custom field max_length must be 1..={MODAL_VALUE_MAX_LEN}"
            )));
        }
        if min_length > max_length {
            return Err(DomainError::Validation(
                "custom field min_length cannot exceed max_length".to_owned(),
            ));
        }

        Ok(Self {
            key,
            label,
            placeholder,
            required,
            min_length,
            max_length,
            style,
        })
    }
}

/// Support ticket category belonging to a guild.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketCategory {
    /// Category ID.
    pub id: CategoryId,
    /// Owning guild ID.
    pub guild_id: GuildId,
    /// Category display name.
    pub name: String,
    /// Optional emoji badge.
    pub emoji: Option<String>,
    /// Optional category description.
    pub description: Option<String>,
    /// Sort position in selector menus.
    pub position: i32,
    /// Up to 3 validated custom modal fields.
    pub custom_fields: Vec<CustomFieldDef>,
}

impl TicketCategory {
    /// Creates a validated [`TicketCategory`] enforcing at most [`MAX_CUSTOM_FIELDS`].
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::Validation`] if `name` is empty, `custom_fields.len() > 3`,
    /// or field keys duplicate.
    pub fn new(
        id: CategoryId,
        guild_id: GuildId,
        name: impl Into<String>,
        emoji: Option<String>,
        description: Option<String>,
        position: i32,
        custom_fields: Vec<CustomFieldDef>,
    ) -> Result<Self, DomainError> {
        let name = name.into().trim().to_owned();
        if name.is_empty() || name.chars().count() > 100 {
            return Err(DomainError::Validation(
                "ticket category name must be 1..=100 characters".to_owned(),
            ));
        }
        if custom_fields.len() > MAX_CUSTOM_FIELDS {
            return Err(DomainError::Validation(format!(
                "ticket category supports at most {MAX_CUSTOM_FIELDS} custom fields"
            )));
        }
        let mut keys = BTreeSet::new();
        for field in &custom_fields {
            if !keys.insert(field.key.as_str()) {
                return Err(DomainError::Validation(format!(
                    "duplicate custom field key: {}",
                    field.key
                )));
            }
        }

        Ok(Self {
            id,
            guild_id,
            name,
            emoji,
            description,
            position,
            custom_fields,
        })
    }
}

/// Scheduled automatic close request on an active ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledClose {
    /// Staff member who scheduled the timer.
    pub scheduled_by: UserId,
    /// UTC epoch milliseconds when the ticket should close.
    pub execute_at_epoch_ms: i64,
    /// Optional close reason.
    pub reason: Option<String>,
}

/// Inactivity check verdict for a ticket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InactivityStatus {
    /// Ticket has recent activity or is closed.
    Active,
    /// Ticket crossed the warning threshold (default `36h`).
    ShouldWarn,
    /// Ticket crossed the auto-close threshold (default `48h`).
    ShouldClose,
}

/// Support ticket aggregate enforcing valid lifecycle transitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ticket {
    /// Ticket ID.
    pub id: TicketId,
    /// Owning guild ID.
    pub guild_id: GuildId,
    /// Category ID (inherited by subtickets).
    pub category_id: CategoryId,
    /// Linked Discord channel ID (if created).
    pub channel_id: Option<ChannelId>,
    /// Ticket creator user ID.
    pub author_id: UserId,
    /// Monotonic guild-scoped ticket sequence number.
    pub sequence_number: u64,
    /// Current lifecycle state.
    pub status: TicketStatus,
    /// Staff member currently claiming the ticket.
    pub claimed_by: Option<UserId>,
    /// Optional parent ticket ID if this is a subticket.
    pub parent_ticket_id: Option<TicketId>,
    /// Nesting depth (`0..=2`).
    pub depth: u8,
    /// Ticket subject.
    pub subject: String,
    /// Timestamp when opened (UTC epoch ms).
    pub opened_at_epoch_ms: i64,
    /// Last recorded member/staff activity timestamp (UTC epoch ms).
    pub last_activity_epoch_ms: i64,
    /// Timestamp when closed (UTC epoch ms).
    pub closed_at_epoch_ms: Option<i64>,
    /// Pending scheduled close timer, if any.
    pub scheduled_close: Option<ScheduledClose>,
}

impl Ticket {
    /// Creates a new root ticket in [`TicketStatus::Open`].
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::Validation`] if `subject` is empty or `sequence_number == 0`.
    #[allow(clippy::too_many_arguments)]
    pub fn open_root(
        id: TicketId,
        guild_id: GuildId,
        category_id: CategoryId,
        channel_id: Option<ChannelId>,
        author_id: UserId,
        sequence_number: u64,
        subject: impl Into<String>,
        now_ms: i64,
    ) -> Result<Self, DomainError> {
        let subject = validate_subject(&subject.into(), sequence_number)?;
        Ok(Self {
            id,
            guild_id,
            category_id,
            channel_id,
            author_id,
            sequence_number,
            status: TicketStatus::Open,
            claimed_by: None,
            parent_ticket_id: None,
            depth: 0,
            subject,
            opened_at_epoch_ms: now_ms,
            last_activity_epoch_ms: now_ms,
            closed_at_epoch_ms: None,
            scheduled_close: None,
        })
    }

    /// Creates a subticket under `parent`, requiring an active parent, enforcing
    /// [`MAX_SUBTICKET_DEPTH`], and inheriting `parent.category_id`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::Validation`] if `parent` is closed, depth exceeds `2`,
    /// or `subject` is empty.
    #[allow(clippy::too_many_arguments)]
    pub fn open_subticket(
        id: TicketId,
        parent: &Self,
        channel_id: Option<ChannelId>,
        author_id: UserId,
        sequence_number: u64,
        subject: impl Into<String>,
        now_ms: i64,
    ) -> Result<Self, DomainError> {
        if parent.status == TicketStatus::Closed {
            return Err(DomainError::Validation(
                "cannot create a subticket under a closed parent ticket".to_owned(),
            ));
        }
        if parent.depth >= MAX_SUBTICKET_DEPTH {
            return Err(DomainError::Validation(format!(
                "subticket nesting depth cannot exceed {MAX_SUBTICKET_DEPTH}"
            )));
        }
        let subject = validate_subject(&subject.into(), sequence_number)?;
        Ok(Self {
            id,
            guild_id: parent.guild_id,
            category_id: parent.category_id,
            channel_id,
            author_id,
            sequence_number,
            status: TicketStatus::Open,
            claimed_by: None,
            parent_ticket_id: Some(parent.id),
            depth: parent.depth + 1,
            subject,
            opened_at_epoch_ms: now_ms,
            last_activity_epoch_ms: now_ms,
            closed_at_epoch_ms: None,
            scheduled_close: None,
        })
    }

    /// Claims an [`TicketStatus::Open`] ticket for `staff_id`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::Validation`] if the ticket is already claimed or closed.
    pub fn claim(&mut self, staff_id: UserId) -> Result<(), DomainError> {
        match self.status {
            TicketStatus::Open => {
                self.status = TicketStatus::Claimed;
                self.claimed_by = Some(staff_id);
                Ok(())
            }
            TicketStatus::Claimed => Err(DomainError::Validation(
                "ticket is already claimed; use transfer instead".to_owned(),
            )),
            TicketStatus::Closed => Err(DomainError::Validation(
                "cannot claim a closed ticket".to_owned(),
            )),
        }
    }

    /// Transfers an active ticket (`Open` or `Claimed`) to `new_staff_id`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::Validation`] if the ticket is [`TicketStatus::Closed`].
    pub fn transfer(&mut self, new_staff_id: UserId) -> Result<(), DomainError> {
        if self.status == TicketStatus::Closed {
            return Err(DomainError::Validation(
                "cannot transfer a closed ticket".to_owned(),
            ));
        }
        self.status = TicketStatus::Claimed;
        self.claimed_by = Some(new_staff_id);
        Ok(())
    }

    /// Releases a claimed ticket back to [`TicketStatus::Open`].
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::Validation`] if the ticket is [`TicketStatus::Closed`]
    /// or not currently claimed.
    pub fn unclaim(&mut self) -> Result<(), DomainError> {
        match self.status {
            TicketStatus::Claimed => {
                self.status = TicketStatus::Open;
                self.claimed_by = None;
                Ok(())
            }
            TicketStatus::Open => Err(DomainError::Validation(
                "ticket is not currently claimed".to_owned(),
            )),
            TicketStatus::Closed => Err(DomainError::Validation(
                "cannot unclaim a closed ticket".to_owned(),
            )),
        }
    }

    /// Closes an active ticket and clears any pending scheduled close.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::Validation`] if the ticket is already closed.
    pub fn close(&mut self, closed_at_epoch_ms: i64) -> Result<(), DomainError> {
        if self.status == TicketStatus::Closed {
            return Err(DomainError::Validation(
                "ticket is already closed".to_owned(),
            ));
        }
        self.status = TicketStatus::Closed;
        self.closed_at_epoch_ms = Some(closed_at_epoch_ms);
        self.scheduled_close = None;
        Ok(())
    }

    /// Reopens a closed ticket into [`TicketStatus::Open`].
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::Validation`] if the ticket is not closed.
    pub fn reopen(&mut self, reopened_at_epoch_ms: i64) -> Result<(), DomainError> {
        if self.status != TicketStatus::Closed {
            return Err(DomainError::Validation(
                "only closed tickets can be reopened".to_owned(),
            ));
        }
        self.status = TicketStatus::Open;
        self.claimed_by = None;
        self.closed_at_epoch_ms = None;
        self.last_activity_epoch_ms = reopened_at_epoch_ms;
        self.scheduled_close = None;
        Ok(())
    }

    /// Evaluates inactivity status against `cfg` thresholds (`36h` warn / `48h` close).
    #[must_use]
    pub fn evaluate_inactivity(&self, now_ms: i64, cfg: &TicketConfig) -> InactivityStatus {
        if self.status == TicketStatus::Closed {
            return InactivityStatus::Active;
        }
        let elapsed_ms = now_ms.saturating_sub(self.last_activity_epoch_ms).max(0);
        let close_ms =
            i64::try_from(cfg.close_inactive_secs).map_or(i64::MAX, |s| s.saturating_mul(1_000));
        if elapsed_ms >= close_ms {
            return InactivityStatus::ShouldClose;
        }
        let warn_ms =
            i64::try_from(cfg.warn_inactive_secs).map_or(i64::MAX, |s| s.saturating_mul(1_000));
        if elapsed_ms >= warn_ms {
            return InactivityStatus::ShouldWarn;
        }
        InactivityStatus::Active
    }
}

fn validate_subject(raw: &str, sequence_number: u64) -> Result<String, DomainError> {
    if sequence_number == 0 {
        return Err(DomainError::Validation(
            "ticket sequence_number must be >= 1".to_owned(),
        ));
    }
    let trimmed = raw.trim().to_owned();
    if trimmed.is_empty() || trimmed.chars().count() > 200 {
        return Err(DomainError::Validation(
            "ticket subject must be 1..=200 characters".to_owned(),
        ));
    }
    Ok(trimmed)
}

/// Internal staff note attached to a support ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketNote {
    /// Note ID.
    pub id: u64,
    /// Parent ticket ID.
    pub ticket_id: TicketId,
    /// Owning guild ID.
    pub guild_id: GuildId,
    /// Staff member who wrote the note.
    pub author_id: UserId,
    /// Note body.
    pub content: String,
    /// Creation timestamp (UTC epoch ms).
    pub created_at_epoch_ms: i64,
}

impl TicketNote {
    /// Creates a validated internal ticket note.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::Validation`] if `content` is empty or the ticket
    /// already reached [`MAX_NOTES_PER_TICKET`].
    pub fn new(
        id: u64,
        ticket_id: TicketId,
        guild_id: GuildId,
        author_id: UserId,
        content: impl Into<String>,
        existing_note_count: usize,
        created_at_epoch_ms: i64,
    ) -> Result<Self, DomainError> {
        if existing_note_count >= MAX_NOTES_PER_TICKET {
            return Err(DomainError::Validation(format!(
                "a ticket cannot have more than {MAX_NOTES_PER_TICKET} notes"
            )));
        }
        let content = content.into().trim().to_owned();
        if content.is_empty() || content.chars().count() > 2000 {
            return Err(DomainError::Validation(
                "ticket note content must be 1..=2000 characters".to_owned(),
            ));
        }
        Ok(Self {
            id,
            ticket_id,
            guild_id,
            author_id,
            content,
            created_at_epoch_ms,
        })
    }

    /// Returns `true` only when `actor_id` authored this note.
    #[must_use]
    pub fn can_delete(&self, actor_id: UserId) -> bool {
        self.author_id == actor_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn category_enforces_max_three_custom_fields_and_modal_bounds() -> Result<(), DomainError> {
        let f1 = CustomFieldDef::new(
            "env",
            "Environment",
            None,
            true,
            1,
            50,
            CustomFieldStyle::Short,
        )?;
        let f2 = CustomFieldDef::new("id", "User ID", None, false, 0, 30, CustomFieldStyle::Short)?;
        let f3 = CustomFieldDef::new(
            "log",
            "Details",
            None,
            true,
            5,
            500,
            CustomFieldStyle::Paragraph,
        )?;
        let f4 = CustomFieldDef::new(
            "extra",
            "Extra",
            None,
            false,
            0,
            10,
            CustomFieldStyle::Short,
        )?;

        assert!(
            CustomFieldDef::new(
                "bad",
                "x".repeat(46),
                None,
                true,
                0,
                10,
                CustomFieldStyle::Short,
            )
            .is_err()
        );
        assert!(
            CustomFieldDef::new("bad2", "Valid", None, true, 20, 10, CustomFieldStyle::Short)
                .is_err()
        );

        let gid = GuildId::new(1)?;
        let cid = CategoryId::new(2)?;
        let cat = TicketCategory::new(
            cid,
            gid,
            "Support",
            None,
            None,
            0,
            vec![f1.clone(), f2.clone(), f3.clone()],
        )?;
        assert_eq!(cat.custom_fields.len(), 3);

        assert!(
            TicketCategory::new(cid, gid, "Support", None, None, 0, vec![f1, f2, f3, f4]).is_err()
        );
        Ok(())
    }

    #[test]
    fn ticket_state_machine_and_subticket_invariants_hold() -> Result<(), DomainError> {
        let gid = GuildId::new(10)?;
        let cid = CategoryId::new(20)?;
        let author = UserId::new(30)?;
        let staff1 = UserId::new(40)?;
        let staff2 = UserId::new(41)?;

        let mut ticket = Ticket::open_root(
            TicketId::new(1)?,
            gid,
            cid,
            None,
            author,
            1,
            "Need help",
            1_000,
        )?;
        assert_eq!(ticket.status, TicketStatus::Open);

        assert!(ticket.unclaim().is_err());
        ticket.claim(staff1)?;
        assert_eq!(ticket.status, TicketStatus::Claimed);
        assert_eq!(ticket.claimed_by, Some(staff1));

        assert!(ticket.claim(staff2).is_err());
        ticket.transfer(staff2)?;
        assert_eq!(ticket.claimed_by, Some(staff2));

        ticket.unclaim()?;
        assert_eq!(ticket.status, TicketStatus::Open);
        assert_eq!(ticket.claimed_by, None);

        let sub1 =
            Ticket::open_subticket(TicketId::new(2)?, &ticket, None, staff1, 2, "Sub 1", 2_000)?;
        assert_eq!(sub1.category_id, cid);
        assert_eq!(sub1.depth, 1);

        let sub2 =
            Ticket::open_subticket(TicketId::new(3)?, &sub1, None, staff1, 3, "Sub 2", 3_000)?;
        assert_eq!(sub2.depth, 2);
        assert!(
            Ticket::open_subticket(TicketId::new(4)?, &sub2, None, staff1, 4, "Sub 3", 4_000)
                .is_err()
        );

        let cfg = TicketConfig::default();
        assert_eq!(
            ticket.evaluate_inactivity(1_000 + 35 * 3_600_000, &cfg),
            InactivityStatus::Active
        );
        assert_eq!(
            ticket.evaluate_inactivity(1_000 + 36 * 3_600_000, &cfg),
            InactivityStatus::ShouldWarn
        );
        assert_eq!(
            ticket.evaluate_inactivity(1_000 + 48 * 3_600_000, &cfg),
            InactivityStatus::ShouldClose
        );

        ticket.claim(staff1)?;
        ticket.close(5_000)?;
        assert_eq!(ticket.status, TicketStatus::Closed);
        assert!(ticket.unclaim().is_err());
        assert!(ticket.transfer(staff2).is_err());
        assert!(ticket.claim(staff1).is_err());
        assert!(
            Ticket::open_subticket(
                TicketId::new(5)?,
                &ticket,
                None,
                staff1,
                5,
                "Late sub",
                6_000
            )
            .is_err()
        );

        ticket.reopen(7_000)?;
        assert_eq!(ticket.status, TicketStatus::Open);
        assert_eq!(ticket.closed_at_epoch_ms, None);
        assert_eq!(ticket.claimed_by, None);

        let note = TicketNote::new(1, ticket.id, gid, staff1, "Checked logs", 0, 8_000)?;
        assert!(note.can_delete(staff1));
        assert!(!note.can_delete(staff2));
        assert!(
            TicketNote::new(
                2,
                ticket.id,
                gid,
                staff1,
                "Overflow",
                MAX_NOTES_PER_TICKET,
                9_000
            )
            .is_err()
        );
        Ok(())
    }
}
