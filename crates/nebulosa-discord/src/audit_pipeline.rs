//! Audit, Voice State, and Watchdog gateway event pipeline (Phase 7).

use std::collections::HashMap;
use std::sync::Arc;

use nebulosa_app::DiscordGatewayPort;
use nebulosa_app::audit::{AuditEventInput, AuditRecordOutcome, AuditService};
use nebulosa_domain::{ChannelId, GuildId, MessageId, RoleId, UserId};
use tokio::sync::RwLock;
use twilight_model::gateway::payload::incoming::{
    BanAdd, BanRemove, ChannelCreate, ChannelDelete, ChannelUpdate, MessageDelete,
    MessageDeleteBulk, MessageUpdate, RoleCreate, RoleDelete, RoleUpdate, VoiceStateUpdate,
};

use crate::{BotDependencies, DiscordError};

/// Voice channel transition classified by [`VoiceStateTracker`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceTransition {
    /// Member entered a voice/stage channel (`None -> Some(channel_id)`).
    Joined {
        /// Joined channel ID.
        channel_id: ChannelId,
    },
    /// Member left voice (`Some(channel_id) -> None`).
    Left {
        /// Departed channel ID.
        channel_id: ChannelId,
    },
    /// Member moved between voice channels (`Some(from) -> Some(to)`).
    Moved {
        /// Previous voice channel ID.
        from_channel_id: ChannelId,
        /// Destination voice channel ID.
        to_channel_id: ChannelId,
    },
    /// Non-channel update (mute/deafen/stream toggle) leaving channel unchanged.
    Unchanged,
}

/// Thread-safe voice channel state tracker keyed by `(guild_id, user_id)`.
#[derive(Debug, Default)]
pub struct VoiceStateTracker {
    states: RwLock<HashMap<(u64, u64), Option<u64>>>,
}

impl VoiceStateTracker {
    /// Creates an empty [`VoiceStateTracker`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies an incoming `(guild_id, user_id, new_channel_id)` state update and returns
    /// the resulting [`VoiceTransition`].
    pub async fn apply_update(
        &self,
        guild_id: GuildId,
        user_id: UserId,
        new_channel_id: Option<ChannelId>,
    ) -> VoiceTransition {
        let key = (guild_id.get(), user_id.get());
        let new_raw = new_channel_id.map(ChannelId::get);
        let prev_raw = {
            let mut guard = self.states.write().await;
            let previous = guard.get(&key).copied().flatten();
            if let Some(ch) = new_raw {
                guard.insert(key, Some(ch));
            } else {
                guard.remove(&key);
            }
            previous
        };

        let prev_channel = prev_raw.and_then(|id| ChannelId::new(id).ok());
        match (prev_channel, new_channel_id) {
            (None, Some(joined)) => VoiceTransition::Joined { channel_id: joined },
            (Some(left), None) => VoiceTransition::Left { channel_id: left },
            (Some(from), Some(to)) if from != to => VoiceTransition::Moved {
                from_channel_id: from,
                to_channel_id: to,
            },
            _ => VoiceTransition::Unchanged,
        }
    }

    /// Returns the currently tracked voice channel for `(guild_id, user_id)`, if any.
    pub async fn current_channel(&self, guild_id: GuildId, user_id: UserId) -> Option<ChannelId> {
        let guard = self.states.read().await;
        guard
            .get(&(guild_id.get(), user_id.get()))
            .copied()
            .flatten()
            .and_then(|id| ChannelId::new(id).ok())
    }

    /// Drops all tracked voice state entries belonging to `guild_id`.
    pub async fn clear_guild(&self, guild_id: GuildId) {
        let mut guard = self.states.write().await;
        let target_gid = guild_id.get();
        guard.retain(|(gid, _), _| *gid != target_gid);
    }
}

/// Gateway channel lifecycle event variants routed to [`handle_channel_audit_event`].
#[derive(Debug, Clone, Copy)]
pub enum ChannelAuditEvent<'a> {
    /// `CHANNEL_CREATE` payload.
    Create(&'a ChannelCreate),
    /// `CHANNEL_UPDATE` payload.
    Update(&'a ChannelUpdate),
    /// `CHANNEL_DELETE` payload.
    Delete(&'a ChannelDelete),
}

/// Gateway role lifecycle event variants routed to [`handle_role_audit_event`].
#[derive(Debug, Clone, Copy)]
pub enum RoleAuditEvent<'a> {
    /// `GUILD_ROLE_CREATE` payload.
    Create(&'a RoleCreate),
    /// `GUILD_ROLE_UPDATE` payload.
    Update(&'a RoleUpdate),
    /// `GUILD_ROLE_DELETE` payload.
    Delete(&'a RoleDelete),
}

/// Gateway ban lifecycle event variants routed to [`handle_ban_audit_event`].
#[derive(Debug, Clone, Copy)]
pub enum BanAuditEvent<'a> {
    /// `GUILD_BAN_ADD` payload.
    Add(&'a BanAdd),
    /// `GUILD_BAN_REMOVE` payload.
    Remove(&'a BanRemove),
}

/// Gateway message lifecycle event variants routed to [`handle_message_audit_event`].
///
/// Only message metadata (message IDs, channel ID, guild ID, and optional author ID) is
/// inspected so `Intents::MESSAGE_CONTENT` and in-memory message caching remain unnecessary.
#[derive(Debug, Clone, Copy)]
pub enum MessageAuditEvent<'a> {
    /// `MESSAGE_UPDATE` payload.
    Update(&'a MessageUpdate),
    /// `MESSAGE_DELETE` payload.
    Delete(&'a MessageDelete),
    /// `MESSAGE_DELETE_BULK` payload.
    DeleteBulk(&'a MessageDeleteBulk),
}

/// Constructs an [`AuditService`] from [`BotDependencies`] if `audit_repo` is configured.
#[must_use]
pub fn build_audit_service(deps: &BotDependencies) -> Option<AuditService> {
    let audit_repo = deps.audit_repo.as_ref()?;
    let mut service = AuditService::new(
        Arc::clone(&deps.guild_configs),
        Arc::clone(audit_repo),
        Arc::clone(&deps.translator),
    );
    if let Some(gateway) = &deps.gateway {
        service = service.with_gateway(Arc::clone(gateway) as Arc<dyn DiscordGatewayPort>);
    }
    Some(service)
}

/// Tracks a `VOICE_STATE_UPDATE` event and records `voice.join`, `voice.leave`, or
/// `voice.move` through [`AuditService`]. Mute/deafen updates are ignored (`Ok(None)`).
///
/// # Errors
///
/// Returns [`DiscordError`] on invalid snowflake IDs or local audit persistence failures.
pub async fn handle_voice_state_update(
    update: &VoiceStateUpdate,
    tracker: &VoiceStateTracker,
    deps: &BotDependencies,
) -> Result<Option<AuditRecordOutcome>, DiscordError> {
    let Some(tw_guild_id) = update.guild_id else {
        return Ok(None);
    };
    let guild_id = GuildId::new(tw_guild_id.get())?;
    let user_id = UserId::new(update.user_id.get())?;
    let new_channel = update
        .channel_id
        .map(|id| ChannelId::new(id.get()))
        .transpose()?;

    let transition = tracker.apply_update(guild_id, user_id, new_channel).await;
    record_voice_transition_audit(guild_id, user_id, transition, deps).await
}

/// Records an already-computed [`VoiceTransition`] via [`AuditService`].
///
/// Kept separate from [`VoiceStateTracker::apply_update`] so the gateway can
/// update in-memory voice state synchronously in shard order even when optional
/// audit tasks are shed under load.
///
/// # Errors
///
/// Returns [`DiscordError`] on local audit persistence failures.
pub async fn record_voice_transition_audit(
    guild_id: GuildId,
    user_id: UserId,
    transition: VoiceTransition,
    deps: &BotDependencies,
) -> Result<Option<AuditRecordOutcome>, DiscordError> {
    let Some(service) = build_audit_service(deps) else {
        return Ok(None);
    };

    let (kind, channel_id, summary, details_json) = match transition {
        VoiceTransition::Joined { channel_id } => (
            "voice.join",
            Some(channel_id),
            format!(
                "Member <@{}> joined voice channel <#{}>.",
                user_id.get(),
                channel_id.get()
            ),
            format!("{{\"channel_id\":{}}}", channel_id.get()),
        ),
        VoiceTransition::Left { channel_id } => (
            "voice.leave",
            Some(channel_id),
            format!(
                "Member <@{}> left voice channel <#{}>.",
                user_id.get(),
                channel_id.get()
            ),
            format!("{{\"channel_id\":{}}}", channel_id.get()),
        ),
        VoiceTransition::Moved {
            from_channel_id,
            to_channel_id,
        } => (
            "voice.move",
            Some(to_channel_id),
            format!(
                "Member <@{}> moved from <#{}> to <#{}>.",
                user_id.get(),
                from_channel_id.get(),
                to_channel_id.get()
            ),
            format!(
                "{{\"from_channel_id\":{},\"to_channel_id\":{}}}",
                from_channel_id.get(),
                to_channel_id.get()
            ),
        ),
        VoiceTransition::Unchanged => return Ok(None),
    };

    let outcome = service
        .record_event(AuditEventInput {
            guild_id,
            kind: kind.to_owned(),
            actor_id: Some(user_id),
            target_user_id: Some(user_id),
            channel_id,
            summary,
            details_json: Some(details_json),
        })
        .await?;

    Ok(Some(outcome))
}

/// Records `channel.create`, `channel.update`, or `channel.delete` via [`AuditService`].
///
/// # Errors
///
/// Returns [`DiscordError`] on invalid snowflake IDs or local audit persistence failures.
pub async fn handle_channel_audit_event(
    event: ChannelAuditEvent<'_>,
    deps: &BotDependencies,
) -> Result<Option<AuditRecordOutcome>, DiscordError> {
    let (kind, channel) = match event {
        ChannelAuditEvent::Create(c) => ("channel.create", &c.0),
        ChannelAuditEvent::Update(c) => ("channel.update", &c.0),
        ChannelAuditEvent::Delete(c) => ("channel.delete", &c.0),
    };
    let Some(tw_guild_id) = channel.guild_id else {
        return Ok(None);
    };
    let Some(service) = build_audit_service(deps) else {
        return Ok(None);
    };

    let guild_id = GuildId::new(tw_guild_id.get())?;
    let channel_id = ChannelId::new(channel.id.get())?;
    let name = channel.name.as_deref().unwrap_or("unnamed-channel");
    let escaped_name = escape_json_str(name);
    let details_json = format!(
        "{{\"channel_id\":{},\"name\":\"{escaped_name}\",\"kind\":\"{:?}\"}}",
        channel_id.get(),
        channel.kind
    );

    let summary = match event {
        ChannelAuditEvent::Create(_) => {
            format!("Channel <#{}> (`#{name}`) created.", channel_id.get())
        }
        ChannelAuditEvent::Update(_) => {
            format!("Channel <#{}> (`#{name}`) updated.", channel_id.get())
        }
        ChannelAuditEvent::Delete(_) => {
            format!("Channel `#{name}` (`{}`) deleted.", channel_id.get())
        }
    };

    let outcome = service
        .record_event(AuditEventInput {
            guild_id,
            kind: kind.to_owned(),
            actor_id: None,
            target_user_id: None,
            channel_id: Some(channel_id),
            summary,
            details_json: Some(details_json),
        })
        .await?;

    Ok(Some(outcome))
}

/// Records `role.create`, `role.update`, or `role.delete` via [`AuditService`].
///
/// # Errors
///
/// Returns [`DiscordError`] on invalid snowflake IDs or local audit persistence failures.
pub async fn handle_role_audit_event(
    event: RoleAuditEvent<'_>,
    deps: &BotDependencies,
) -> Result<Option<AuditRecordOutcome>, DiscordError> {
    let Some(service) = build_audit_service(deps) else {
        return Ok(None);
    };

    let (guild_id, kind, summary, details_json) = match event {
        RoleAuditEvent::Create(ev) => {
            let gid = GuildId::new(ev.guild_id.get())?;
            let rid = RoleId::new(ev.role.id.get())?;
            let escaped_name = escape_json_str(&ev.role.name);
            let details = format!(
                "{{\"role_id\":{},\"name\":\"{escaped_name}\",\"position\":{}}}",
                rid.get(),
                ev.role.position
            );
            (
                gid,
                "role.create",
                format!("Role <@&{}> (`{}`) created.", rid.get(), ev.role.name),
                details,
            )
        }
        RoleAuditEvent::Update(ev) => {
            let gid = GuildId::new(ev.guild_id.get())?;
            let rid = RoleId::new(ev.role.id.get())?;
            let escaped_name = escape_json_str(&ev.role.name);
            let details = format!(
                "{{\"role_id\":{},\"name\":\"{escaped_name}\",\"position\":{}}}",
                rid.get(),
                ev.role.position
            );
            (
                gid,
                "role.update",
                format!("Role <@&{}> (`{}`) updated.", rid.get(), ev.role.name),
                details,
            )
        }
        RoleAuditEvent::Delete(ev) => {
            let gid = GuildId::new(ev.guild_id.get())?;
            let rid = RoleId::new(ev.role_id.get())?;
            let details = format!("{{\"role_id\":{}}}", rid.get());
            (
                gid,
                "role.delete",
                format!("Role `{}` deleted.", rid.get()),
                details,
            )
        }
    };

    let outcome = service
        .record_event(AuditEventInput {
            guild_id,
            kind: kind.to_owned(),
            actor_id: None,
            target_user_id: None,
            channel_id: None,
            summary,
            details_json: Some(details_json),
        })
        .await?;

    Ok(Some(outcome))
}

/// Records `guild.ban_add` or `guild.ban_remove` via [`AuditService`].
///
/// # Errors
///
/// Returns [`DiscordError`] on invalid snowflake IDs or local audit persistence failures.
pub async fn handle_ban_audit_event(
    event: BanAuditEvent<'_>,
    deps: &BotDependencies,
) -> Result<Option<AuditRecordOutcome>, DiscordError> {
    let Some(service) = build_audit_service(deps) else {
        return Ok(None);
    };

    let (tw_guild_id, user, kind, verb) = match event {
        BanAuditEvent::Add(ev) => (ev.guild_id, &ev.user, "guild.ban_add", "banned from"),
        BanAuditEvent::Remove(ev) => (ev.guild_id, &ev.user, "guild.ban_remove", "unbanned in"),
    };
    let guild_id = GuildId::new(tw_guild_id.get())?;
    let user_id = UserId::new(user.id.get())?;
    let escaped_username = escape_json_str(&user.name);
    let details_json = format!(
        "{{\"user_id\":{},\"username\":\"{escaped_username}\"}}",
        user_id.get()
    );

    let outcome = service
        .record_event(AuditEventInput {
            guild_id,
            kind: kind.to_owned(),
            actor_id: None,
            target_user_id: Some(user_id),
            channel_id: None,
            summary: format!("User <@{}> (`{}`) {verb} server.", user_id.get(), user.name),
            details_json: Some(details_json),
        })
        .await?;

    Ok(Some(outcome))
}

/// Records metadata-only `message.update`, `message.delete`, or `message.delete_bulk`
/// audit events via [`AuditService`] without accessing message body contents or requiring
/// `Intents::MESSAGE_CONTENT`.
///
/// Direct messages (`guild_id == None`) and bot-authored `MESSAGE_UPDATE` events
/// (`author.bot == true`) are ignored cleanly (`Ok(None)`).
///
/// # Errors
///
/// Returns [`DiscordError`] on invalid snowflake IDs or local audit persistence failures.
pub async fn handle_message_audit_event(
    event: MessageAuditEvent<'_>,
    deps: &BotDependencies,
) -> Result<Option<AuditRecordOutcome>, DiscordError> {
    let (guild_id, kind, actor_id, channel_id, summary, details_json) = match event {
        MessageAuditEvent::Update(msg) => {
            let Some(tw_guild_id) = msg.guild_id else {
                return Ok(None);
            };
            if msg.author.bot {
                return Ok(None);
            }
            let gid = GuildId::new(tw_guild_id.get())?;
            let cid = ChannelId::new(msg.channel_id.get())?;
            let mid = MessageId::new(msg.id.get())?;
            let aid = UserId::new(msg.author.id.get())?;
            (
                gid,
                "message.update",
                Some(aid),
                cid,
                format!(
                    "Message `{}` edited in <#{}> by <@{}>.",
                    mid.get(),
                    cid.get(),
                    aid.get()
                ),
                format!(
                    "{{\"message_id\":{},\"channel_id\":{},\"author_id\":{}}}",
                    mid.get(),
                    cid.get(),
                    aid.get()
                ),
            )
        }
        MessageAuditEvent::Delete(ev) => {
            let Some(tw_guild_id) = ev.guild_id else {
                return Ok(None);
            };
            let gid = GuildId::new(tw_guild_id.get())?;
            let cid = ChannelId::new(ev.channel_id.get())?;
            let mid = MessageId::new(ev.id.get())?;
            (
                gid,
                "message.delete",
                None,
                cid,
                format!("Message `{}` deleted in <#{}>.", mid.get(), cid.get()),
                format!(
                    "{{\"message_id\":{},\"channel_id\":{}}}",
                    mid.get(),
                    cid.get()
                ),
            )
        }
        MessageAuditEvent::DeleteBulk(ev) => {
            let Some(tw_guild_id) = ev.guild_id else {
                return Ok(None);
            };
            let gid = GuildId::new(tw_guild_id.get())?;
            let cid = ChannelId::new(ev.channel_id.get())?;
            for id in &ev.ids {
                let _ = MessageId::new(id.get())?;
            }
            let count = ev.ids.len();
            (
                gid,
                "message.delete_bulk",
                None,
                cid,
                format!("Bulk deleted {count} message(s) in <#{}>.", cid.get()),
                format!("{{\"message_count\":{count},\"channel_id\":{}}}", cid.get()),
            )
        }
    };

    let Some(service) = build_audit_service(deps) else {
        return Ok(None);
    };

    let outcome = service
        .record_event(AuditEventInput {
            guild_id,
            kind: kind.to_owned(),
            actor_id,
            target_user_id: None,
            channel_id: Some(channel_id),
            summary,
            details_json: Some(details_json),
        })
        .await?;

    Ok(Some(outcome))
}

/// Records a runtime watchdog telemetry alert (such as shard reconnect, outbox lag,
/// or renderer saturation) into the unified audit pipeline.
///
/// # Errors
///
/// Returns [`DiscordError`] on validation or local audit persistence failures.
pub async fn record_watchdog_alert(
    guild_id: GuildId,
    component: &str,
    severity: &str,
    message: &str,
    details_json: Option<String>,
    deps: &BotDependencies,
) -> Result<Option<AuditRecordOutcome>, DiscordError> {
    let Some(service) = build_audit_service(deps) else {
        return Ok(None);
    };

    let clean_component = component.trim();
    let clean_severity = severity.trim();
    let summary = format!("[{clean_severity}] {clean_component}: {}", message.trim());
    let details = details_json.or_else(|| {
        Some(format!(
            "{{\"component\":\"{}\",\"severity\":\"{}\"}}",
            escape_json_str(clean_component),
            escape_json_str(clean_severity)
        ))
    });

    let outcome = service
        .record_event(AuditEventInput {
            guild_id,
            kind: "watchdog.alert".to_owned(),
            actor_id: None,
            target_user_id: None,
            channel_id: None,
            summary,
            details_json: details,
        })
        .await?;

    Ok(Some(outcome))
}

fn escape_json_str(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out
}
