//! Structured guild audit logging service persisted via `AuditLogRepo` (Phase 7).

use std::fmt::{self, Write as _};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use nebulosa_domain::{ChannelId, DomainError, GuildId, Locale, UserId};

use crate::{
    AppError, AuditLogEntry, AuditLogRepo, ClockPort, DiscordGatewayPort, FluentArgs,
    GuildConfigService, SystemClock, Translator,
};

const MAX_SUMMARY_CHARS: usize = 500;
const MAX_DETAILS_CHARS: usize = 700;
const MAX_MESSAGE_CHARS: usize = 1_900;

static NEXT_AUDIT_ID_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_audit_id(now_ms: i64) -> u64 {
    let ts = u64::try_from(now_ms.max(0)).unwrap_or(0);
    let capped_ts = ts.min((1_u64 << 43) - 1);
    let seq = NEXT_AUDIT_ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let low = (seq % 0xF_FFFF) + 1;
    (capped_ts << 20) | low
}

/// Structured input describing an auditable guild or watchdog event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEventInput {
    /// Owning Discord guild identifier.
    pub guild_id: GuildId,
    /// Structured event category (for example `"voice.join"`, `"channel.delete"`, `"watchdog.alert"`).
    pub kind: String,
    /// Optional actor user ID who initiated the event.
    pub actor_id: Option<UserId>,
    /// Optional target user ID affected by the event.
    pub target_user_id: Option<UserId>,
    /// Optional channel ID associated with the event.
    pub channel_id: Option<ChannelId>,
    /// Concise human-readable event summary.
    pub summary: String,
    /// Optional structured JSON details payload.
    pub details_json: Option<String>,
}

/// Result returned by [`AuditService::record_event`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRecordOutcome {
    /// Persisted audit log entry (with assigned monotonic ID and timestamp).
    pub entry: AuditLogEntry,
    /// Channel ID where a Components V2 summary was dispatched, if configured and delivered.
    pub dispatched_channel_id: Option<ChannelId>,
    /// Non-fatal error message if Discord channel dispatch failed after local persistence.
    pub dispatch_error: Option<String>,
}

/// Application service recording structured guild audit logs locally and dispatching
/// localized Components V2 summaries to the configured audit channel.
#[derive(Clone)]
pub struct AuditService {
    guild_configs: Arc<GuildConfigService>,
    audit_repo: Arc<dyn AuditLogRepo>,
    translator: Arc<Translator>,
    gateway: Option<Arc<dyn DiscordGatewayPort>>,
    clock: Arc<dyn ClockPort>,
}

impl fmt::Debug for AuditService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuditService")
            .field("has_gateway", &self.gateway.is_some())
            .finish_non_exhaustive()
    }
}

impl AuditService {
    /// Creates a new [`AuditService`] backed by `guild_configs`, `audit_repo`, and `translator`.
    #[must_use]
    pub fn new(
        guild_configs: Arc<GuildConfigService>,
        audit_repo: Arc<dyn AuditLogRepo>,
        translator: Arc<Translator>,
    ) -> Self {
        Self {
            guild_configs,
            audit_repo,
            translator,
            gateway: None,
            clock: Arc::new(SystemClock),
        }
    }

    /// Attaches a [`DiscordGatewayPort`] for dispatching summaries to `audit_log_channel_id`.
    #[must_use]
    pub fn with_gateway(mut self, gateway: Arc<dyn DiscordGatewayPort>) -> Self {
        self.gateway = Some(gateway);
        self
    }

    /// Overrides the [`ClockPort`] (used in deterministic tests).
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn ClockPort>) -> Self {
        self.clock = clock;
        self
    }

    /// Persists an audit event atomically via [`AuditLogRepo::record_audit_log`] and, when
    /// `cfg.audit_log_channel_id` and `DiscordGatewayPort` are configured, dispatches a crisp
    /// summary message without failing the caller if Discord delivery errors.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Domain`] on empty `kind`/`summary` or [`AppError::Storage`] if
    /// local persistence fails.
    pub async fn record_event(
        &self,
        input: AuditEventInput,
    ) -> Result<AuditRecordOutcome, AppError> {
        let kind = input.kind.trim();
        if kind.is_empty() {
            return Err(AppError::Domain(DomainError::Validation(
                "audit event kind cannot be empty".to_owned(),
            )));
        }
        let summary = input.summary.trim();
        if summary.is_empty() {
            return Err(AppError::Domain(DomainError::Validation(
                "audit event summary cannot be empty".to_owned(),
            )));
        }

        let details_json = input
            .details_json
            .map(|raw| raw.trim().to_owned())
            .filter(|raw| !raw.is_empty());

        let now_ms = self.clock.now_epoch_ms();
        let entry = AuditLogEntry {
            id: next_audit_id(now_ms),
            guild_id: input.guild_id,
            kind: kind.to_owned(),
            actor_id: input.actor_id,
            target_user_id: input.target_user_id,
            channel_id: input.channel_id,
            summary: truncate_chars(summary, MAX_SUMMARY_CHARS),
            details_json,
            created_at_epoch_ms: now_ms,
        };

        self.audit_repo.record_audit_log(&entry).await?;

        let mut dispatched_channel_id = None;
        let mut dispatch_error = None;

        if let Some(gateway) = &self.gateway {
            match self.guild_configs.get_or_default(input.guild_id).await {
                Ok(cfg) => {
                    if let Some(channel_id) = cfg.audit_log_channel_id {
                        let body = self.format_channel_summary(cfg.locale, &entry);
                        match gateway
                            .send_channel_message(input.guild_id, channel_id, &body)
                            .await
                        {
                            Ok(_) => dispatched_channel_id = Some(channel_id),
                            Err(err) => {
                                tracing::warn!(
                                    error = %err,
                                    guild_id = %input.guild_id,
                                    channel_id = %channel_id,
                                    kind = %entry.kind,
                                    "failed dispatching audit summary to Discord channel"
                                );
                                dispatch_error = Some(err.to_string());
                            }
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        guild_id = %input.guild_id,
                        kind = %entry.kind,
                        "failed loading guild config for audit channel dispatch"
                    );
                    dispatch_error = Some(err.to_string());
                }
            }
        }

        Ok(AuditRecordOutcome {
            entry,
            dispatched_channel_id,
            dispatch_error,
        })
    }

    /// Lists up to `limit` recent [`AuditLogEntry`] records for `guild_id`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Storage`] if reading from [`AuditLogRepo`] fails.
    pub async fn list_recent(
        &self,
        guild_id: GuildId,
        limit: u32,
    ) -> Result<Vec<AuditLogEntry>, AppError> {
        self.audit_repo.list_audit_logs(guild_id, limit).await
    }

    fn format_channel_summary(&self, locale: Locale, entry: &AuditLogEntry) -> String {
        let mut args = FluentArgs::new();
        args.set("action", entry.kind.as_str());
        let title = self
            .translator
            .translate(locale, "audit-log-title", Some(&args))
            .unwrap_or_else(|_| format!("Audit Event · {}", entry.kind));

        let mut out = String::new();
        let _ = writeln!(out, "## {title}");
        let _ = writeln!(out, "{}", entry.summary);

        if let Some(actor_id) = entry.actor_id {
            let _ = writeln!(out, "• Actor: <@{}> (`{}`)", actor_id.get(), actor_id.get());
        }
        if let Some(target_id) = entry.target_user_id {
            let _ = writeln!(
                out,
                "• Target: <@{}> (`{}`)",
                target_id.get(),
                target_id.get()
            );
        }
        if let Some(channel_id) = entry.channel_id {
            let _ = writeln!(
                out,
                "• Channel: <#{}> (`{}`)",
                channel_id.get(),
                channel_id.get()
            );
        }
        if let Some(details) = entry.details_json.as_deref() {
            let truncated = truncate_chars(details, MAX_DETAILS_CHARS);
            let _ = write!(out, "```json\n{truncated}\n```");
        }

        truncate_chars(out.trim_end(), MAX_MESSAGE_CHARS)
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = text.chars().take(keep).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use nebulosa_domain::{GuildConfig, MessageId, RoleId};

    use super::*;
    use crate::{BoxFuture, GuildConfigRepo, NebulosaCaches};

    #[derive(Default)]
    struct InMemoryGuildRepo {
        configs: Mutex<HashMap<GuildId, GuildConfig>>,
    }

    impl GuildConfigRepo for InMemoryGuildRepo {
        fn get_guild_config(
            &self,
            guild_id: GuildId,
        ) -> BoxFuture<'_, Result<Option<GuildConfig>, AppError>> {
            Box::pin(async move {
                let guard = self
                    .configs
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                Ok(guard.get(&guild_id).cloned())
            })
        }

        fn upsert_guild_config<'a>(
            &'a self,
            config: &'a GuildConfig,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                let mut guard = self
                    .configs
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                guard.insert(config.guild_id, config.clone());
                Ok(())
            })
        }
    }

    #[derive(Default)]
    struct InMemoryAuditRepo {
        entries: Mutex<Vec<AuditLogEntry>>,
    }

    impl AuditLogRepo for InMemoryAuditRepo {
        fn record_audit_log<'a>(
            &'a self,
            entry: &'a AuditLogEntry,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                let mut guard = self
                    .entries
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                guard.push(entry.clone());
                Ok(())
            })
        }

        fn list_audit_logs(
            &self,
            guild_id: GuildId,
            limit: u32,
        ) -> BoxFuture<'_, Result<Vec<AuditLogEntry>, AppError>> {
            Box::pin(async move {
                let guard = self
                    .entries
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                let mut out: Vec<AuditLogEntry> = guard
                    .iter()
                    .filter(|e| e.guild_id == guild_id)
                    .cloned()
                    .collect();
                out.sort_by(|a, b| {
                    b.created_at_epoch_ms
                        .cmp(&a.created_at_epoch_ms)
                        .then_with(|| b.id.cmp(&a.id))
                });
                out.truncate(limit as usize);
                Ok(out)
            })
        }
    }

    struct StubGateway {
        fail_send: bool,
        sent: Mutex<Vec<(GuildId, ChannelId, String)>>,
    }

    impl StubGateway {
        fn ok() -> Self {
            Self {
                fail_send: false,
                sent: Mutex::new(Vec::new()),
            }
        }

        fn failing() -> Self {
            Self {
                fail_send: true,
                sent: Mutex::new(Vec::new()),
            }
        }
    }

    impl DiscordGatewayPort for StubGateway {
        fn send_channel_message<'a>(
            &'a self,
            guild_id: GuildId,
            channel_id: ChannelId,
            text: &'a str,
        ) -> BoxFuture<'a, Result<MessageId, AppError>> {
            Box::pin(async move {
                if self.fail_send {
                    return Err(AppError::Discord("missing access".to_owned()));
                }
                let mut guard = self
                    .sent
                    .lock()
                    .map_err(|e| AppError::Discord(e.to_string()))?;
                guard.push((guild_id, channel_id, text.to_owned()));
                Ok(MessageId::new(9_001)?)
            })
        }

        fn send_direct_message<'a>(
            &'a self,
            _user_id: UserId,
            _text: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async { Ok(()) })
        }

        fn apply_timeout<'a>(
            &'a self,
            _guild_id: GuildId,
            _user_id: UserId,
            _duration_secs: u64,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async { Ok(()) })
        }

        fn remove_timeout<'a>(
            &'a self,
            _guild_id: GuildId,
            _user_id: UserId,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async { Ok(()) })
        }

        fn kick_member<'a>(
            &'a self,
            _guild_id: GuildId,
            _user_id: UserId,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async { Ok(()) })
        }

        fn ban_member<'a>(
            &'a self,
            _guild_id: GuildId,
            _user_id: UserId,
            _delete_message_seconds: u32,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async { Ok(()) })
        }

        fn unban_member<'a>(
            &'a self,
            _guild_id: GuildId,
            _user_id: UserId,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async { Ok(()) })
        }

        fn sync_member_roles<'a>(
            &'a self,
            _guild_id: GuildId,
            _user_id: UserId,
            _add_roles: &'a [RoleId],
            _remove_roles: &'a [RoleId],
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async { Ok(()) })
        }
    }

    struct FixedClock(i64);
    impl ClockPort for FixedClock {
        fn now_epoch_ms(&self) -> i64 {
            self.0
        }
    }

    #[tokio::test]
    async fn audit_service_persists_and_dispatches_to_channel_without_failing_on_send_error()
    -> Result<(), Box<dyn std::error::Error>> {
        let gid = GuildId::new(100)?;
        let ch = ChannelId::new(555)?;
        let uid = UserId::new(42)?;
        let guild_repo = Arc::new(InMemoryGuildRepo::default());
        let mut cfg = GuildConfig::new(gid);
        cfg.locale = Locale::En;
        cfg.audit_log_channel_id = Some(ch);
        guild_repo.upsert_guild_config(&cfg).await?;

        let configs = Arc::new(GuildConfigService::new(
            guild_repo,
            NebulosaCaches::default(),
        ));
        let audit_repo = Arc::new(InMemoryAuditRepo::default());
        let translator = Arc::new(Translator::new()?);
        let gateway = Arc::new(StubGateway::ok());

        let service = AuditService::new(
            Arc::clone(&configs),
            Arc::clone(&audit_repo) as Arc<dyn AuditLogRepo>,
            Arc::clone(&translator),
        )
        .with_gateway(Arc::clone(&gateway) as Arc<dyn DiscordGatewayPort>)
        .with_clock(Arc::new(FixedClock(1_700_000_000_000)));

        let outcome = service
            .record_event(AuditEventInput {
                guild_id: gid,
                kind: "voice.join".to_owned(),
                actor_id: Some(uid),
                target_user_id: Some(uid),
                channel_id: Some(ch),
                summary: "Member joined voice channel".to_owned(),
                details_json: Some("{\"channel_id\":555}".to_owned()),
            })
            .await?;

        assert_eq!(outcome.dispatched_channel_id, Some(ch));
        assert!(outcome.dispatch_error.is_none());
        assert_eq!(service.list_recent(gid, 10).await?.len(), 1);
        {
            let sent = gateway
                .sent
                .lock()
                .map_err(|e| AppError::Discord(e.to_string()))?;
            assert_eq!(sent.len(), 1);
            assert!(sent[0].2.contains("voice.join"));
            assert!(sent[0].2.contains("Member joined voice channel"));
        }

        // Gateway send failure remains non-fatal to callers once audit entry persists.
        let failing_service = AuditService::new(
            configs,
            Arc::clone(&audit_repo) as Arc<dyn AuditLogRepo>,
            translator,
        )
        .with_gateway(Arc::new(StubGateway::failing()))
        .with_clock(Arc::new(FixedClock(1_700_000_001_000)));

        let second = failing_service
            .record_event(AuditEventInput {
                guild_id: gid,
                kind: "watchdog.alert".to_owned(),
                actor_id: None,
                target_user_id: None,
                channel_id: None,
                summary: "Shard latency spike".to_owned(),
                details_json: None,
            })
            .await?;

        assert!(second.dispatched_channel_id.is_none());
        assert!(second.dispatch_error.is_some());
        assert_eq!(failing_service.list_recent(gid, 10).await?.len(), 2);

        let empty_kind = failing_service
            .record_event(AuditEventInput {
                guild_id: gid,
                kind: "   ".to_owned(),
                actor_id: None,
                target_user_id: None,
                channel_id: None,
                summary: "valid".to_owned(),
                details_json: None,
            })
            .await;
        assert!(matches!(empty_kind, Err(AppError::Domain(_))));
        Ok(())
    }
}
