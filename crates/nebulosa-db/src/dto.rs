//! Internal serde DTOs and lossless domain/database conversions.

use std::collections::{BTreeMap, BTreeSet};

use nebulosa_domain::{
    CategoryId, ChannelId, CustomFieldDef, CustomFieldStyle, DomainError, GreetingConfig,
    GreetingMode, GuildConfig, GuildId, Infraction, InfractionId, InfractionKind, LevelRoleMode,
    LevelRoleTier, Locale, MemberEconomy, OutboxEntity, OutboxOp, PermissionKey, RoleId,
    ScheduledClose, SetupPolicy, Ticket, TicketCategory, TicketConfig, TicketId, TicketNote,
    TicketStatus, UserId, WarnThresholds, XpConfig,
};
use serde::{Deserialize, Serialize};

use crate::DbError;

pub(crate) fn u64_to_i64(value: u64, field: &'static str) -> Result<i64, DbError> {
    i64::try_from(value)
        .map_err(|_| DbError::InvalidData(format!("{field} value {value} exceeds i64::MAX")))
}

pub(crate) fn i64_to_u64(value: i64, field: &'static str) -> Result<u64, DbError> {
    u64::try_from(value)
        .map_err(|_| DbError::InvalidData(format!("{field} value {value} cannot be negative")))
}

pub(crate) fn i64_to_u32(value: i64, field: &'static str) -> Result<u32, DbError> {
    u32::try_from(value)
        .map_err(|_| DbError::InvalidData(format!("{field} value {value} out of u32 range")))
}

pub(crate) fn i64_to_u8(value: i64, field: &'static str) -> Result<u8, DbError> {
    u8::try_from(value)
        .map_err(|_| DbError::InvalidData(format!("{field} value {value} out of u8 range")))
}

pub(crate) fn i64_to_i32(value: i64, field: &'static str) -> Result<i32, DbError> {
    i32::try_from(value)
        .map_err(|_| DbError::InvalidData(format!("{field} value {value} out of i32 range")))
}

pub(crate) fn parse_outbox_entity(raw: &str) -> Result<OutboxEntity, DbError> {
    match raw {
        "guild_config" => Ok(OutboxEntity::GuildConfig),
        "ticket" => Ok(OutboxEntity::Ticket),
        "ticket_category" => Ok(OutboxEntity::TicketCategory),
        "ticket_note" => Ok(OutboxEntity::TicketNote),
        "infraction" => Ok(OutboxEntity::Infraction),
        "member_economy" => Ok(OutboxEntity::MemberEconomy),
        "transcript_metadata" => Ok(OutboxEntity::TranscriptMetadata),
        "audit_log" => Ok(OutboxEntity::AuditLog),
        other => Err(DbError::InvalidData(format!(
            "unknown outbox entity_type: {other}"
        ))),
    }
}

pub(crate) fn parse_outbox_op(raw: &str) -> Result<OutboxOp, DbError> {
    match raw {
        "upsert" => Ok(OutboxOp::Upsert),
        "delete" => Ok(OutboxOp::Delete),
        other => Err(DbError::InvalidData(format!("unknown outbox op: {other}"))),
    }
}

pub(crate) const fn ticket_status_as_str(status: TicketStatus) -> &'static str {
    match status {
        TicketStatus::Open => "open",
        TicketStatus::Claimed => "claimed",
        TicketStatus::Closed => "closed",
    }
}

pub(crate) fn parse_ticket_status(raw: &str) -> Result<TicketStatus, DbError> {
    match raw {
        "open" => Ok(TicketStatus::Open),
        "claimed" => Ok(TicketStatus::Claimed),
        "closed" => Ok(TicketStatus::Closed),
        other => Err(DbError::InvalidData(format!(
            "unknown ticket status: {other}"
        ))),
    }
}

pub(crate) const fn infraction_kind_as_str(kind: InfractionKind) -> &'static str {
    match kind {
        InfractionKind::Warn => "warn",
        InfractionKind::Mute => "mute",
        InfractionKind::Kick => "kick",
        InfractionKind::Ban => "ban",
        InfractionKind::Tempban => "tempban",
    }
}

pub(crate) fn parse_infraction_kind(raw: &str) -> Result<InfractionKind, DbError> {
    match raw {
        "warn" => Ok(InfractionKind::Warn),
        "mute" => Ok(InfractionKind::Mute),
        "kick" => Ok(InfractionKind::Kick),
        "ban" => Ok(InfractionKind::Ban),
        "tempban" => Ok(InfractionKind::Tempban),
        other => Err(DbError::InvalidData(format!(
            "unknown infraction kind: {other}"
        ))),
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SetupPolicyDto {
    AdminOrManageServer,
    StrictAdminOnly,
}

impl From<SetupPolicy> for SetupPolicyDto {
    fn from(value: SetupPolicy) -> Self {
        match value {
            SetupPolicy::AdminOrManageServer => Self::AdminOrManageServer,
            SetupPolicy::StrictAdminOnly => Self::StrictAdminOnly,
        }
    }
}

impl From<SetupPolicyDto> for SetupPolicy {
    fn from(value: SetupPolicyDto) -> Self {
        match value {
            SetupPolicyDto::AdminOrManageServer => Self::AdminOrManageServer,
            SetupPolicyDto::StrictAdminOnly => Self::StrictAdminOnly,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LevelRoleModeDto {
    HighestOnly,
    Cumulative,
}

impl From<LevelRoleMode> for LevelRoleModeDto {
    fn from(value: LevelRoleMode) -> Self {
        match value {
            LevelRoleMode::HighestOnly => Self::HighestOnly,
            LevelRoleMode::Cumulative => Self::Cumulative,
        }
    }
}

impl From<LevelRoleModeDto> for LevelRoleMode {
    fn from(value: LevelRoleModeDto) -> Self {
        match value {
            LevelRoleModeDto::HighestOnly => Self::HighestOnly,
            LevelRoleModeDto::Cumulative => Self::Cumulative,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GreetingModeDto {
    Card,
    Text,
}

impl From<GreetingMode> for GreetingModeDto {
    fn from(value: GreetingMode) -> Self {
        match value {
            GreetingMode::Card => Self::Card,
            GreetingMode::Text => Self::Text,
        }
    }
}

impl From<GreetingModeDto> for GreetingMode {
    fn from(value: GreetingModeDto) -> Self {
        match value {
            GreetingModeDto::Card => Self::Card,
            GreetingModeDto::Text => Self::Text,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct WarnThresholdsDto {
    pub mute_at: Option<u32>,
    pub mute_duration_secs: u64,
    pub kick_at: Option<u32>,
    pub ban_at: Option<u32>,
}

impl From<&WarnThresholds> for WarnThresholdsDto {
    fn from(value: &WarnThresholds) -> Self {
        Self {
            mute_at: value.mute_at,
            mute_duration_secs: value.mute_duration_secs,
            kick_at: value.kick_at,
            ban_at: value.ban_at,
        }
    }
}

impl From<WarnThresholdsDto> for WarnThresholds {
    fn from(value: WarnThresholdsDto) -> Self {
        Self {
            mute_at: value.mute_at,
            mute_duration_secs: value.mute_duration_secs,
            kick_at: value.kick_at,
            ban_at: value.ban_at,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct LevelRoleTierDto {
    pub level: u32,
    pub role_id: i64,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct XpConfigDto {
    pub enabled: bool,
    pub xp_per_message: u32,
    pub cooldown_secs: u64,
    pub min_chars: usize,
    pub ignored_channels: Vec<i64>,
    pub base_xp: u64,
    pub notify_channel_id: Option<i64>,
    pub level_role_mode: LevelRoleModeDto,
    pub level_roles: Vec<LevelRoleTierDto>,
}

impl From<&XpConfig> for XpConfigDto {
    fn from(value: &XpConfig) -> Self {
        Self {
            enabled: value.enabled,
            xp_per_message: value.xp_per_message,
            cooldown_secs: value.cooldown_secs,
            min_chars: value.min_chars,
            ignored_channels: value
                .ignored_channels
                .iter()
                .map(|c| c.to_db_i64())
                .collect(),
            base_xp: value.base_xp,
            notify_channel_id: value.notify_channel_id.map(ChannelId::to_db_i64),
            level_role_mode: value.level_role_mode.into(),
            level_roles: value
                .level_roles
                .iter()
                .map(|tier| LevelRoleTierDto {
                    level: tier.level,
                    role_id: tier.role_id.to_db_i64(),
                })
                .collect(),
        }
    }
}

impl TryFrom<XpConfigDto> for XpConfig {
    type Error = DbError;

    fn try_from(value: XpConfigDto) -> Result<Self, Self::Error> {
        let mut ignored_channels = BTreeSet::new();
        for raw in value.ignored_channels {
            ignored_channels.insert(ChannelId::from_db_i64(raw)?);
        }
        let notify_channel_id = value
            .notify_channel_id
            .map(ChannelId::from_db_i64)
            .transpose()?;
        let mut level_roles = Vec::with_capacity(value.level_roles.len());
        for tier in value.level_roles {
            level_roles.push(LevelRoleTier {
                level: tier.level,
                role_id: RoleId::from_db_i64(tier.role_id)?,
            });
        }
        Ok(Self {
            enabled: value.enabled,
            xp_per_message: value.xp_per_message,
            cooldown_secs: value.cooldown_secs,
            min_chars: value.min_chars,
            ignored_channels,
            base_xp: value.base_xp,
            notify_channel_id,
            level_role_mode: value.level_role_mode.into(),
            level_roles,
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TicketConfigDto {
    pub warn_inactive_secs: u64,
    pub close_inactive_secs: u64,
    pub max_custom_fields: u8,
    pub retention_days: u32,
}

impl From<&TicketConfig> for TicketConfigDto {
    fn from(value: &TicketConfig) -> Self {
        Self {
            warn_inactive_secs: value.warn_inactive_secs,
            close_inactive_secs: value.close_inactive_secs,
            max_custom_fields: value.max_custom_fields,
            retention_days: value.retention_days,
        }
    }
}

impl From<TicketConfigDto> for TicketConfig {
    fn from(value: TicketConfigDto) -> Self {
        Self {
            warn_inactive_secs: value.warn_inactive_secs,
            close_inactive_secs: value.close_inactive_secs,
            max_custom_fields: value.max_custom_fields,
            retention_days: value.retention_days,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct GreetingConfigDto {
    pub enabled: bool,
    pub channel_id: Option<i64>,
    pub mode: GreetingModeDto,
    pub custom_message: Option<String>,
}

impl From<&GreetingConfig> for GreetingConfigDto {
    fn from(value: &GreetingConfig) -> Self {
        Self {
            enabled: value.enabled,
            channel_id: value.channel_id.map(ChannelId::to_db_i64),
            mode: value.mode.into(),
            custom_message: value.custom_message.clone(),
        }
    }
}

impl TryFrom<GreetingConfigDto> for GreetingConfig {
    type Error = DbError;

    fn try_from(value: GreetingConfigDto) -> Result<Self, Self::Error> {
        Ok(Self {
            enabled: value.enabled,
            channel_id: value.channel_id.map(ChannelId::from_db_i64).transpose()?,
            mode: value.mode.into(),
            custom_message: value.custom_message,
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct GuildConfigJsonDto {
    pub setup_policy: SetupPolicyDto,
    pub moderator_role_id: Option<i64>,
    pub permission_roles: BTreeMap<String, Vec<i64>>,
    pub audit_log_channel_id: Option<i64>,
    pub warn_thresholds: WarnThresholdsDto,
    pub xp: XpConfigDto,
    pub tickets: TicketConfigDto,
    pub welcome: GreetingConfigDto,
    pub goodbye: GreetingConfigDto,
    pub daily_base_coins: u64,
}

impl From<&GuildConfig> for GuildConfigJsonDto {
    fn from(value: &GuildConfig) -> Self {
        let mut permission_roles = BTreeMap::new();
        for (key, roles) in &value.permission_roles {
            permission_roles.insert(
                key.as_str().to_owned(),
                roles.iter().map(|r| r.to_db_i64()).collect(),
            );
        }
        Self {
            setup_policy: value.setup_policy.into(),
            moderator_role_id: value.moderator_role_id.map(RoleId::to_db_i64),
            permission_roles,
            audit_log_channel_id: value.audit_log_channel_id.map(ChannelId::to_db_i64),
            warn_thresholds: (&value.warn_thresholds).into(),
            xp: (&value.xp).into(),
            tickets: (&value.tickets).into(),
            welcome: (&value.welcome).into(),
            goodbye: (&value.goodbye).into(),
            daily_base_coins: value.daily_base_coins,
        }
    }
}

impl GuildConfigJsonDto {
    pub(crate) fn into_domain(
        self,
        guild_id: GuildId,
        locale: Locale,
    ) -> Result<GuildConfig, DbError> {
        let mut permission_roles = BTreeMap::new();
        for (raw_key, raw_roles) in self.permission_roles {
            let key = PermissionKey::from_key(&raw_key)?;
            let mut roles = Vec::with_capacity(raw_roles.len());
            for raw_role in raw_roles {
                roles.push(RoleId::from_db_i64(raw_role)?);
            }
            permission_roles.insert(key, roles);
        }

        let cfg = GuildConfig {
            guild_id,
            locale,
            setup_policy: self.setup_policy.into(),
            moderator_role_id: self
                .moderator_role_id
                .map(RoleId::from_db_i64)
                .transpose()?,
            permission_roles,
            audit_log_channel_id: self
                .audit_log_channel_id
                .map(ChannelId::from_db_i64)
                .transpose()?,
            warn_thresholds: self.warn_thresholds.into(),
            xp: self.xp.try_into()?,
            tickets: self.tickets.into(),
            welcome: self.welcome.try_into()?,
            goodbye: self.goodbye.try_into()?,
            daily_base_coins: self.daily_base_coins,
        };
        cfg.validate()?;
        Ok(cfg)
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct GuildConfigOutboxPayload {
    pub guild_id: i64,
    pub locale: String,
    pub config_json: String,
    pub updated_at_epoch_ms: i64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CustomFieldStyleDto {
    Short,
    Paragraph,
}

impl From<CustomFieldStyle> for CustomFieldStyleDto {
    fn from(value: CustomFieldStyle) -> Self {
        match value {
            CustomFieldStyle::Short => Self::Short,
            CustomFieldStyle::Paragraph => Self::Paragraph,
        }
    }
}

impl From<CustomFieldStyleDto> for CustomFieldStyle {
    fn from(value: CustomFieldStyleDto) -> Self {
        match value {
            CustomFieldStyleDto::Short => Self::Short,
            CustomFieldStyleDto::Paragraph => Self::Paragraph,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct CustomFieldDefDto {
    pub key: String,
    pub label: String,
    pub placeholder: Option<String>,
    pub required: bool,
    pub min_length: u16,
    pub max_length: u16,
    pub style: CustomFieldStyleDto,
}

impl From<&CustomFieldDef> for CustomFieldDefDto {
    fn from(value: &CustomFieldDef) -> Self {
        Self {
            key: value.key.clone(),
            label: value.label.clone(),
            placeholder: value.placeholder.clone(),
            required: value.required,
            min_length: value.min_length,
            max_length: value.max_length,
            style: value.style.into(),
        }
    }
}

impl TryFrom<CustomFieldDefDto> for CustomFieldDef {
    type Error = DomainError;

    fn try_from(value: CustomFieldDefDto) -> Result<Self, Self::Error> {
        Self::new(
            value.key,
            value.label,
            value.placeholder,
            value.required,
            value.min_length,
            value.max_length,
            value.style.into(),
        )
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TicketCategoryOutboxPayload {
    pub id: i64,
    pub guild_id: i64,
    pub name: String,
    pub emoji: Option<String>,
    pub description: Option<String>,
    pub position: i32,
    pub custom_fields_json: String,
    pub updated_at_epoch_ms: i64,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TicketOutboxPayload {
    pub id: i64,
    pub guild_id: i64,
    pub category_id: i64,
    pub channel_id: Option<i64>,
    pub author_id: i64,
    pub sequence_number: i64,
    pub status: String,
    pub claimed_by: Option<i64>,
    pub parent_ticket_id: Option<i64>,
    pub depth: i64,
    pub subject: String,
    pub opened_at_epoch_ms: i64,
    pub last_activity_epoch_ms: i64,
    pub closed_at_epoch_ms: Option<i64>,
    pub scheduled_close_by: Option<i64>,
    pub scheduled_close_at_epoch_ms: Option<i64>,
    pub scheduled_close_reason: Option<String>,
    pub updated_at_epoch_ms: i64,
}

impl TicketOutboxPayload {
    pub(crate) fn from_domain(ticket: &Ticket, updated_at_epoch_ms: i64) -> Result<Self, DbError> {
        Ok(Self {
            id: ticket.id.to_db_i64(),
            guild_id: ticket.guild_id.to_db_i64(),
            category_id: ticket.category_id.to_db_i64(),
            channel_id: ticket.channel_id.map(ChannelId::to_db_i64),
            author_id: ticket.author_id.to_db_i64(),
            sequence_number: u64_to_i64(ticket.sequence_number, "ticket.sequence_number")?,
            status: ticket_status_as_str(ticket.status).to_owned(),
            claimed_by: ticket.claimed_by.map(UserId::to_db_i64),
            parent_ticket_id: ticket.parent_ticket_id.map(TicketId::to_db_i64),
            depth: i64::from(ticket.depth),
            subject: ticket.subject.clone(),
            opened_at_epoch_ms: ticket.opened_at_epoch_ms,
            last_activity_epoch_ms: ticket.last_activity_epoch_ms,
            closed_at_epoch_ms: ticket.closed_at_epoch_ms,
            scheduled_close_by: ticket
                .scheduled_close
                .as_ref()
                .map(|sc| sc.scheduled_by.to_db_i64()),
            scheduled_close_at_epoch_ms: ticket
                .scheduled_close
                .as_ref()
                .map(|sc| sc.execute_at_epoch_ms),
            scheduled_close_reason: ticket
                .scheduled_close
                .as_ref()
                .and_then(|sc| sc.reason.clone()),
            updated_at_epoch_ms,
        })
    }

    pub(crate) fn into_domain(self) -> Result<Ticket, DbError> {
        let scheduled_close = match (self.scheduled_close_by, self.scheduled_close_at_epoch_ms) {
            (Some(by), Some(at)) => Some(ScheduledClose {
                scheduled_by: UserId::from_db_i64(by)?,
                execute_at_epoch_ms: at,
                reason: self.scheduled_close_reason,
            }),
            (None, None) => None,
            _ => {
                return Err(DbError::InvalidData(
                    "inconsistent scheduled_close columns".to_owned(),
                ));
            }
        };

        Ok(Ticket {
            id: TicketId::from_db_i64(self.id)?,
            guild_id: GuildId::from_db_i64(self.guild_id)?,
            category_id: CategoryId::from_db_i64(self.category_id)?,
            channel_id: self.channel_id.map(ChannelId::from_db_i64).transpose()?,
            author_id: UserId::from_db_i64(self.author_id)?,
            sequence_number: i64_to_u64(self.sequence_number, "ticket.sequence_number")?,
            status: parse_ticket_status(&self.status)?,
            claimed_by: self.claimed_by.map(UserId::from_db_i64).transpose()?,
            parent_ticket_id: self
                .parent_ticket_id
                .map(TicketId::from_db_i64)
                .transpose()?,
            depth: i64_to_u8(self.depth, "ticket.depth")?,
            subject: self.subject,
            opened_at_epoch_ms: self.opened_at_epoch_ms,
            last_activity_epoch_ms: self.last_activity_epoch_ms,
            closed_at_epoch_ms: self.closed_at_epoch_ms,
            scheduled_close,
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TicketNoteOutboxPayload {
    pub id: i64,
    pub ticket_id: i64,
    pub guild_id: i64,
    pub author_id: i64,
    pub content: String,
    pub created_at_epoch_ms: i64,
}

impl TicketNoteOutboxPayload {
    pub(crate) fn from_domain(note: &TicketNote) -> Result<Self, DbError> {
        Ok(Self {
            id: u64_to_i64(note.id, "ticket_note.id")?,
            ticket_id: note.ticket_id.to_db_i64(),
            guild_id: note.guild_id.to_db_i64(),
            author_id: note.author_id.to_db_i64(),
            content: note.content.clone(),
            created_at_epoch_ms: note.created_at_epoch_ms,
        })
    }

    pub(crate) fn into_domain(self) -> Result<TicketNote, DbError> {
        Ok(TicketNote {
            id: i64_to_u64(self.id, "ticket_note.id")?,
            ticket_id: TicketId::from_db_i64(self.ticket_id)?,
            guild_id: GuildId::from_db_i64(self.guild_id)?,
            author_id: UserId::from_db_i64(self.author_id)?,
            content: self.content,
            created_at_epoch_ms: self.created_at_epoch_ms,
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct InfractionOutboxPayload {
    pub id: i64,
    pub guild_id: i64,
    pub target_user_id: i64,
    pub moderator_id: i64,
    pub kind: String,
    pub reason: String,
    pub active: bool,
    pub duration_secs: Option<i64>,
    pub expires_at_epoch_ms: Option<i64>,
    pub created_at_epoch_ms: i64,
    pub revoked_at_epoch_ms: Option<i64>,
    pub revoked_by: Option<i64>,
    pub updated_at_epoch_ms: i64,
}

impl InfractionOutboxPayload {
    pub(crate) fn from_domain(inf: &Infraction, updated_at_epoch_ms: i64) -> Result<Self, DbError> {
        Ok(Self {
            id: inf.id.to_db_i64(),
            guild_id: inf.guild_id.to_db_i64(),
            target_user_id: inf.target_user_id.to_db_i64(),
            moderator_id: inf.moderator_id.to_db_i64(),
            kind: infraction_kind_as_str(inf.kind).to_owned(),
            reason: inf.reason.clone(),
            active: inf.active,
            duration_secs: inf
                .duration_secs
                .map(|s| u64_to_i64(s, "infraction.duration_secs"))
                .transpose()?,
            expires_at_epoch_ms: inf.expires_at_epoch_ms,
            created_at_epoch_ms: inf.created_at_epoch_ms,
            revoked_at_epoch_ms: inf.revoked_at_epoch_ms,
            revoked_by: inf.revoked_by.map(UserId::to_db_i64),
            updated_at_epoch_ms,
        })
    }

    pub(crate) fn into_domain(self) -> Result<Infraction, DbError> {
        Ok(Infraction {
            id: InfractionId::from_db_i64(self.id)?,
            guild_id: GuildId::from_db_i64(self.guild_id)?,
            target_user_id: UserId::from_db_i64(self.target_user_id)?,
            moderator_id: UserId::from_db_i64(self.moderator_id)?,
            kind: parse_infraction_kind(&self.kind)?,
            reason: self.reason,
            active: self.active,
            duration_secs: self
                .duration_secs
                .map(|s| i64_to_u64(s, "infraction.duration_secs"))
                .transpose()?,
            expires_at_epoch_ms: self.expires_at_epoch_ms,
            created_at_epoch_ms: self.created_at_epoch_ms,
            revoked_at_epoch_ms: self.revoked_at_epoch_ms,
            revoked_by: self.revoked_by.map(UserId::from_db_i64).transpose()?,
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct MemberEconomyOutboxPayload {
    pub guild_id: i64,
    pub user_id: i64,
    pub coins: i64,
    pub xp: i64,
    pub level: i64,
    pub daily_streak: i64,
    pub last_daily_claim_epoch_ms: Option<i64>,
    pub last_xp_epoch_ms: Option<i64>,
    pub updated_at_epoch_ms: i64,
}

impl MemberEconomyOutboxPayload {
    pub(crate) fn from_domain(member: &MemberEconomy) -> Result<Self, DbError> {
        Ok(Self {
            guild_id: member.guild_id.to_db_i64(),
            user_id: member.user_id.to_db_i64(),
            coins: u64_to_i64(member.coins, "member_economy.coins")?,
            xp: u64_to_i64(member.xp, "member_economy.xp")?,
            level: i64::from(member.level),
            daily_streak: i64::from(member.daily_streak),
            last_daily_claim_epoch_ms: member.last_daily_claim_epoch_ms,
            last_xp_epoch_ms: member.last_xp_epoch_ms,
            updated_at_epoch_ms: member.updated_at_epoch_ms,
        })
    }

    pub(crate) fn into_domain(self) -> Result<MemberEconomy, DbError> {
        Ok(MemberEconomy {
            guild_id: GuildId::from_db_i64(self.guild_id)?,
            user_id: UserId::from_db_i64(self.user_id)?,
            coins: i64_to_u64(self.coins, "member_economy.coins")?,
            xp: i64_to_u64(self.xp, "member_economy.xp")?,
            level: i64_to_u32(self.level, "member_economy.level")?,
            daily_streak: i64_to_u32(self.daily_streak, "member_economy.daily_streak")?,
            last_daily_claim_epoch_ms: self.last_daily_claim_epoch_ms,
            last_xp_epoch_ms: self.last_xp_epoch_ms,
            updated_at_epoch_ms: self.updated_at_epoch_ms,
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TranscriptMetadataOutboxPayload {
    pub guild_id: i64,
    pub ticket_id: i64,
    pub storage_key: String,
    pub byte_len: i64,
    pub created_at_epoch_ms: i64,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct DeleteEntityOutboxPayload {
    pub guild_id: i64,
    pub id: Option<i64>,
    pub ticket_id: Option<i64>,
    pub user_id: Option<i64>,
    pub storage_key: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct AuditLogPayloadDto {
    pub id: i64,
    pub guild_id: i64,
    pub kind: String,
    pub actor_id: Option<i64>,
    pub target_user_id: Option<i64>,
    pub channel_id: Option<i64>,
    pub summary: String,
    pub details_json: Option<String>,
    pub created_at_epoch_ms: i64,
}

impl AuditLogPayloadDto {
    pub(crate) fn from_domain(entry: &nebulosa_app::AuditLogEntry) -> Result<Self, DbError> {
        Ok(Self {
            id: u64_to_i64(entry.id, "audit_log.id")?,
            guild_id: entry.guild_id.to_db_i64(),
            kind: entry.kind.clone(),
            actor_id: entry.actor_id.map(UserId::to_db_i64),
            target_user_id: entry.target_user_id.map(UserId::to_db_i64),
            channel_id: entry.channel_id.map(ChannelId::to_db_i64),
            summary: entry.summary.clone(),
            details_json: entry.details_json.clone(),
            created_at_epoch_ms: entry.created_at_epoch_ms,
        })
    }

    pub(crate) fn into_domain(self) -> Result<nebulosa_app::AuditLogEntry, DbError> {
        Ok(nebulosa_app::AuditLogEntry {
            id: i64_to_u64(self.id, "audit_log.id")?,
            guild_id: GuildId::from_db_i64(self.guild_id)?,
            kind: self.kind,
            actor_id: self.actor_id.map(UserId::from_db_i64).transpose()?,
            target_user_id: self.target_user_id.map(UserId::from_db_i64).transpose()?,
            channel_id: self.channel_id.map(ChannelId::from_db_i64).transpose()?,
            summary: self.summary,
            details_json: self.details_json,
            created_at_epoch_ms: self.created_at_epoch_ms,
        })
    }
}

pub(crate) fn encode_custom_fields_json(fields: &[CustomFieldDef]) -> Result<String, DbError> {
    let dtos: Vec<CustomFieldDefDto> = fields.iter().map(CustomFieldDefDto::from).collect();
    Ok(serde_json::to_string(&dtos)?)
}

pub(crate) fn decode_custom_fields_json(raw: &str) -> Result<Vec<CustomFieldDef>, DbError> {
    let dtos: Vec<CustomFieldDefDto> = serde_json::from_str(raw)?;
    let mut fields = Vec::with_capacity(dtos.len());
    for dto in dtos {
        fields.push(CustomFieldDef::try_from(dto)?);
    }
    Ok(fields)
}

pub(crate) fn build_ticket_category_domain(
    id_raw: i64,
    guild_id_raw: i64,
    name: String,
    emoji: Option<String>,
    description: Option<String>,
    position_raw: i64,
    custom_fields_json: &str,
) -> Result<TicketCategory, DbError> {
    let id = CategoryId::from_db_i64(id_raw)?;
    let guild_id = GuildId::from_db_i64(guild_id_raw)?;
    let position = i64_to_i32(position_raw, "ticket_category.position")?;
    let custom_fields = decode_custom_fields_json(custom_fields_json)?;
    Ok(TicketCategory::new(
        id,
        guild_id,
        name,
        emoji,
        description,
        position,
        custom_fields,
    )?)
}
