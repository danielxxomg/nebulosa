use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use nebulosa_app::{
    AuditLogEntry, AuditLogRepo, EconomyRepo, GuildConfigRepo, ModerationRepo, OutboxRepo,
    StoragePort, TicketRepo, TranscriptStore,
};
use nebulosa_domain::{
    CategoryId, ChannelId, CustomFieldDef, CustomFieldStyle, GuildConfig, GuildId, Infraction,
    InfractionId, InfractionKind, LeaderboardEntry, LeaderboardSort, LevelRoleMode, LevelRoleTier,
    Locale, MemberEconomy, OutboxEntity, OutboxOp, OutboxRecord, PermissionKey, RoleId,
    ScheduledClose, SetupPolicy, Ticket, TicketCategory, TicketId, TicketNote, TicketStatus,
    UserId, compute_rank, sort_leaderboard,
};
use sqlx::ConnectOptions;
use sqlx::postgres::PgPoolOptions;

use self::common::{TempDbDir, TestClock};
use nebulosa_db::{
    DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES, DbConfig, DualDbAdapter, MAX_SUPABASE_CONNECTIONS,
    POSTGRES_MIGRATION_0001, TURSO_MIGRATION_0001, TURSO_MIGRATION_0002, build_pg_connect_options,
    build_pg_pool_lazy,
};

mod common {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use nebulosa_app::ClockPort;

    static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    pub struct TempDbDir {
        pub path: PathBuf,
    }

    impl TempDbDir {
        pub fn new(prefix: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let seq = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("{prefix}_{nanos}_{seq}"));
            let _ = std::fs::create_dir_all(&path);
            Self { path }
        }
    }

    impl Drop for TempDbDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[derive(Debug)]
    pub struct TestClock {
        pub now: std::sync::Arc<std::sync::atomic::AtomicI64>,
    }

    impl ClockPort for TestClock {
        fn now_epoch_ms(&self) -> i64 {
            self.now.load(Ordering::Relaxed)
        }
    }
}

#[tokio::test]
async fn migrations_are_idempotent_and_create_all_ten_turso_tables()
-> Result<(), Box<dyn std::error::Error>> {
    // Check Turso COMPAT.md invariants in SQL.
    let turso_upper = TURSO_MIGRATION_0001.to_ascii_uppercase();
    assert!(!turso_upper.contains("WITHOUT ROWID"));
    assert!(!turso_upper.contains("VACUUM"));
    assert!(!turso_upper.contains("FILTER (WHERE"));
    assert!(!turso_upper.contains("FILTER(WHERE"));
    assert!(!turso_upper.contains("SKIP LOCKED"));

    assert!(POSTGRES_MIGRATION_0001.contains("CREATE TABLE IF NOT EXISTS guild_configs"));
    assert!(POSTGRES_MIGRATION_0001.contains("CREATE TABLE IF NOT EXISTS ticket_transcripts"));

    // :memory: database
    let mem_adapter = DualDbAdapter::open_in_memory().await?;
    assert_eq!(mem_adapter.backend_name(), "turso-local+supabase-outbox");
    mem_adapter.run_turso_migrations().await?;

    let tables = mem_adapter.list_turso_tables().await?;
    for expected in [
        "schema_migrations",
        "guild_configs",
        "ticket_sequences",
        "ticket_categories",
        "tickets",
        "ticket_notes",
        "infractions",
        "member_economy",
        "ticket_transcripts",
        "sync_outbox",
        "audit_logs",
    ] {
        assert!(
            tables.iter().any(|t| t == expected),
            "missing table {expected} in {tables:?}"
        );
    }
    assert_eq!(mem_adapter.applied_turso_migrations().await?.len(), 2);

    // temp_dir persistent database
    let tmp = TempDbDir::new("nebulosa_db_mig");
    let db_path = tmp.path.join("nested/nebulosa.db");
    let disk_adapter = DualDbAdapter::open(DbConfig {
        turso_path: db_path.clone(),
        supabase_url: None,
        supabase_max_connections: 3,
        transcript_sync_max_bytes: DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES,
    })
    .await?;
    assert!(db_path.exists());
    disk_adapter.run_turso_migrations().await?;
    assert_eq!(disk_adapter.applied_turso_migrations().await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn guild_config_roundtrips_high_bit_snowflakes_and_emits_outbox()
-> Result<(), Box<dyn std::error::Error>> {
    let clock = Arc::new(AtomicI64::new(1_700_000_000_000));
    let adapter = DualDbAdapter::open_with_clock(
        DbConfig {
            turso_path: PathBuf::from(":memory:"),
            supabase_url: None,
            supabase_max_connections: 5,
            transcript_sync_max_bytes: DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES,
        },
        Arc::new(TestClock {
            now: Arc::clone(&clock),
        }),
    )
    .await?;

    let gid = GuildId::new(u64::MAX)?;
    let other_gid = GuildId::new(42)?;
    assert_eq!(adapter.get_guild_config(gid).await?, None);

    let mut cfg = GuildConfig::new(gid);
    cfg.locale = Locale::ZhCn;
    cfg.setup_policy = SetupPolicy::StrictAdminOnly;
    cfg.moderator_role_id = Some(RoleId::new((1_u64 << 63) | 0x63)?);
    cfg.permission_roles
        .insert(PermissionKey::TicketsManage, vec![RoleId::new(777)?]);
    cfg.audit_log_channel_id = Some(ChannelId::new(888)?);
    cfg.warn_thresholds.mute_at = Some(2);
    cfg.warn_thresholds.ban_at = Some(8);
    cfg.xp.level_role_mode = LevelRoleMode::Cumulative;
    cfg.xp.ignored_channels.insert(ChannelId::new(555)?);
    cfg.xp.level_roles.push(LevelRoleTier {
        level: 5,
        role_id: RoleId::new(666)?,
    });
    cfg.welcome.enabled = true;
    cfg.welcome.channel_id = Some(ChannelId::new(333)?);
    cfg.welcome.custom_message = Some("Welcome to orbit".to_owned());
    cfg.daily_base_coins = 250;

    let notify = adapter.outbox_notifier();
    let notified = notify.notified();
    adapter.upsert_guild_config(&cfg).await?;
    tokio::time::timeout(Duration::from_secs(1), notified).await?;

    let loaded = adapter.get_guild_config(gid).await?;
    assert_eq!(loaded.as_ref(), Some(&cfg));
    assert_eq!(adapter.get_guild_config(other_gid).await?, None);

    let pending = adapter.fetch_pending(10).await?;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].guild_id, gid);
    assert_eq!(pending[0].entity, OutboxEntity::GuildConfig);
    assert_eq!(pending[0].op, OutboxOp::Upsert);
    assert_eq!(pending[0].created_at_epoch_ms, 1_700_000_000_000);
    Ok(())
}

async fn assert_ticket_notes_and_close(
    adapter: &DualDbAdapter,
    g1: GuildId,
    g2: GuildId,
    author: UserId,
    staff: UserId,
    cat_id: CategoryId,
    root: &mut Ticket,
) -> Result<(), Box<dyn std::error::Error>> {
    let note = TicketNote::new(1, root.id, g1, staff, "Verified logs", 0, 12_000)?;
    adapter.add_note(&note).await?;
    assert_eq!(adapter.list_notes(g1, root.id).await?, vec![note.clone()]);
    assert_eq!(
        adapter.list_notes(g2, root.id).await?,
        Vec::<TicketNote>::new()
    );
    assert!(!adapter.delete_note(g1, root.id, 1, author).await?);
    assert!(!adapter.delete_note(g2, root.id, 1, staff).await?);
    assert!(adapter.delete_note(g1, root.id, 1, staff).await?);
    assert_eq!(
        adapter.list_notes(g1, root.id).await?,
        Vec::<TicketNote>::new()
    );

    root.claim(staff)?;
    root.close(20_000)?;
    adapter.update_ticket(root).await?;
    let reloaded = adapter.get_ticket(g1, root.id).await?;
    assert_eq!(
        reloaded.as_ref().map(|t| t.status),
        Some(TicketStatus::Closed)
    );
    assert_eq!(
        adapter
            .find_active_by_author_and_category(g1, author, cat_id)
            .await?,
        None
    );
    assert_eq!(adapter.list_active_tickets(g1).await?, Vec::<Ticket>::new());
    Ok(())
}

#[tokio::test]
async fn ticket_repo_atomic_sequences_crud_notes_and_tenant_isolation()
-> Result<(), Box<dyn std::error::Error>> {
    let adapter = DualDbAdapter::open_in_memory().await?;
    let g1 = GuildId::new(100)?;
    let g2 = GuildId::new(200)?;

    // Concurrent atomic sequences start at 1 and never duplicate.
    let (s1, s2, s3, s4, g2_s1) = tokio::try_join!(
        adapter.next_sequence(g1),
        adapter.next_sequence(g1),
        adapter.next_sequence(g1),
        adapter.next_sequence(g1),
        adapter.next_sequence(g2),
    )?;
    let mut g1_seqs = vec![s1, s2, s3, s4];
    g1_seqs.sort_unstable();
    assert_eq!(g1_seqs, vec![1, 2, 3, 4]);
    assert_eq!(g2_s1, 1);

    // Categories
    let cat_id = CategoryId::new(10)?;
    let field = CustomFieldDef::new(
        "platform",
        "Platform",
        Some("PC / Console".to_owned()),
        true,
        2,
        40,
        CustomFieldStyle::Short,
    )?;
    let cat = TicketCategory::new(
        cat_id,
        g1,
        "Billing",
        Some("💳".to_owned()),
        Some("Payment help".to_owned()),
        1,
        vec![field],
    )?;
    adapter.upsert_category(&cat).await?;
    assert_eq!(adapter.list_categories(g1).await?, vec![cat.clone()]);
    assert_eq!(
        adapter.list_categories(g2).await?,
        Vec::<TicketCategory>::new()
    );
    assert!(!adapter.delete_category(g2, cat_id).await?);
    assert!(adapter.delete_category(g1, cat_id).await?);
    assert!(!adapter.delete_category(g1, cat_id).await?);

    // Tickets
    let author = UserId::new(501)?;
    let staff = UserId::new(502)?;
    let chan = ChannelId::new(9001)?;
    let mut root = Ticket::open_root(
        TicketId::new(1001)?,
        g1,
        cat_id,
        Some(chan),
        author,
        1,
        "Cannot connect",
        10_000,
    )?;
    root.scheduled_close = Some(ScheduledClose {
        scheduled_by: staff,
        execute_at_epoch_ms: 50_000,
        reason: Some("awaiting user".to_owned()),
    });
    adapter.create_ticket(&root).await?;

    assert_eq!(adapter.get_ticket(g1, root.id).await?, Some(root.clone()));
    assert_eq!(adapter.get_ticket(g2, root.id).await?, None);
    assert_eq!(
        adapter.get_ticket_by_channel(g1, chan).await?,
        Some(root.clone())
    );
    assert_eq!(adapter.get_ticket_by_channel(g2, chan).await?, None);
    assert_eq!(
        adapter
            .find_active_by_author_and_category(g1, author, cat_id)
            .await?,
        Some(root.clone())
    );
    assert_eq!(adapter.list_active_tickets(g1).await?.len(), 1);
    assert_eq!(adapter.list_active_tickets(g2).await?, Vec::<Ticket>::new());

    assert_ticket_notes_and_close(&adapter, g1, g2, author, staff, cat_id, &mut root).await
}

#[tokio::test]
async fn moderation_repo_filters_expiry_and_tenant_isolation()
-> Result<(), Box<dyn std::error::Error>> {
    let adapter = DualDbAdapter::open_in_memory().await?;
    let g1 = GuildId::new(1)?;
    let g2 = GuildId::new(2)?;
    let u1 = UserId::new(11)?;
    let u2 = UserId::new(22)?;
    let mod_id = UserId::new(99)?;

    let w1 = Infraction::issue(
        InfractionId::new(1)?,
        g1,
        u1,
        mod_id,
        InfractionKind::Warn,
        "spam",
        None,
        1_000,
    )?;
    let mut m1 = Infraction::issue(
        InfractionId::new(2)?,
        g1,
        u1,
        mod_id,
        InfractionKind::Mute,
        "caps",
        Some(10),
        2_000,
    )?;
    let tb2 = Infraction::issue(
        InfractionId::new(3)?,
        g2,
        u2,
        mod_id,
        InfractionKind::Tempban,
        "raid",
        Some(5),
        3_000,
    )?;
    let k1 = Infraction::issue(
        InfractionId::new(4)?,
        g1,
        u2,
        mod_id,
        InfractionKind::Kick,
        "bye",
        None,
        4_000,
    )?;

    for inf in [&w1, &m1, &tb2, &k1] {
        adapter.record_infraction(inf).await?;
    }

    assert_eq!(adapter.get_infraction(g1, w1.id).await?, Some(w1.clone()));
    assert_eq!(adapter.get_infraction(g2, w1.id).await?, None);

    let g1_u1_warns = adapter
        .list_infractions(g1, Some(u1), Some(InfractionKind::Warn), None)
        .await?;
    assert_eq!(g1_u1_warns, vec![w1.clone()]);

    let after_2k = adapter
        .list_infractions(g1, None, None, Some(2_000))
        .await?;
    assert_eq!(after_2k, vec![k1.clone()]);

    // Expiry check across guilds with limit
    let expired_one = adapter.list_expired_active(20_000, 1).await?;
    assert_eq!(expired_one.len(), 1);
    assert_eq!(expired_one[0].id, tb2.id); // 3_000 + 5_000 = 8_000 <= 12_000

    let expired_both = adapter.list_expired_active(20_000, 10).await?;
    assert_eq!(expired_both.len(), 2);

    m1.deactivate(Some(mod_id), 15_000);
    adapter.update_infraction(&m1).await?;
    let after_deactivate = adapter.list_expired_active(20_000, 10).await?;
    assert_eq!(after_deactivate, vec![tb2]);
    Ok(())
}

fn make_member(
    guild_id: GuildId,
    user_id: UserId,
    coins: u64,
    xp: u64,
    level: u32,
    daily_streak: u32,
    updated_at_epoch_ms: i64,
) -> MemberEconomy {
    MemberEconomy {
        guild_id,
        user_id,
        coins,
        xp,
        level,
        daily_streak,
        last_daily_claim_epoch_ms: None,
        last_xp_epoch_ms: None,
        updated_at_epoch_ms,
    }
}

#[tokio::test]
async fn economy_repo_deterministic_leaderboard_parity_with_high_bit_ties()
-> Result<(), Box<dyn std::error::Error>> {
    let adapter = DualDbAdapter::open_in_memory().await?;
    let g1 = GuildId::new(10)?;
    let g2 = GuildId::new(20)?;

    let u_high_bit = UserId::new(u64::MAX)?;
    let u_low_id = UserId::new(5)?;
    let u_mid_id = UserId::new(50)?;
    let u_late = UserId::new(2)?;
    let u_zero = UserId::new(999)?;

    let members = vec![
        make_member(g1, u_high_bit, 100, 500, 4, 1, 1_000),
        make_member(g1, u_low_id, 200, 500, 4, 2, 1_000),
        make_member(g1, u_mid_id, 300, 500, 4, 3, 1_000),
        make_member(g1, u_late, 400, 500, 4, 4, 2_000),
        make_member(g1, u_zero, 0, 0, 0, 0, 500),
        make_member(g2, u_low_id, 9_999, 9_999, 20, 10, 1),
    ];

    for m in &members {
        adapter.upsert_member_economy(m).await?;
    }

    assert_eq!(
        adapter.get_member_economy(g1, u_high_bit).await?.as_ref(),
        Some(&members[0])
    );

    let all_xp = adapter
        .list_all_member_scores(g1, LeaderboardSort::Xp)
        .await?;
    let mut expected: Vec<LeaderboardEntry> = members[..5]
        .iter()
        .map(|m| LeaderboardEntry {
            user_id: m.user_id,
            score: m.xp,
            level: m.level,
            updated_at_epoch_ms: m.updated_at_epoch_ms,
            rank: None,
        })
        .collect();
    sort_leaderboard(&mut expected);

    assert_eq!(all_xp, expected);
    assert_eq!(
        all_xp.iter().map(|e| e.user_id).collect::<Vec<_>>(),
        vec![u_low_id, u_mid_id, u_high_bit, u_late, u_zero]
    );
    assert_eq!(all_xp[4].rank, None);
    assert_eq!(compute_rank(&all_xp, u_high_bit), Some(3));

    // Page 2 with offset=2 preserves exact ranks (3, 4)
    let page2 = adapter
        .list_leaderboard(g1, LeaderboardSort::Xp, 2, 2)
        .await?;
    assert_eq!(page2.len(), 2);
    assert_eq!(page2[0].user_id, u_high_bit);
    assert_eq!(page2[0].rank, Some(3));
    assert_eq!(page2[1].user_id, u_late);
    assert_eq!(page2[1].rank, Some(4));

    let coins_top = adapter
        .list_leaderboard(g1, LeaderboardSort::Coins, 1, 0)
        .await?;
    assert_eq!(coins_top[0].user_id, u_late);
    assert_eq!(coins_top[0].rank, Some(1));
    Ok(())
}

#[tokio::test]
async fn outbox_drain_failure_keeps_unsynced_rows_and_mark_synced_advances()
-> Result<(), Box<dyn std::error::Error>> {
    let opts = build_pg_connect_options("postgresql://postgres:pw@127.0.0.1:1/postgres")?;
    let unreachable_pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_millis(150))
        .connect_lazy_with(opts);

    let adapter = DualDbAdapter::open_in_memory()
        .await?
        .with_pg_pool(unreachable_pool);

    let g1 = GuildId::new(77)?;
    let r1 = OutboxRecord::new(
        g1,
        OutboxEntity::AuditLog,
        "audit-1",
        OutboxOp::Upsert,
        r#"{"id":1,"action":"lock"}"#,
        100,
    )?;
    let r2 = OutboxRecord::new(
        g1,
        OutboxEntity::AuditLog,
        "audit-2",
        OutboxOp::Upsert,
        r#"{"id":2,"action":"unlock"}"#,
        200,
    )?;
    let seq1 = adapter.enqueue(&r1).await?;
    let seq2 = adapter.enqueue(&r2).await?;
    assert!(seq2 > seq1);

    // Failed Postgres drain MUST NOT mark local rows synced.
    let drain_res = adapter.drain_outbox_once(10).await;
    assert!(drain_res.is_err());

    let still_pending = adapter.fetch_pending(10).await?;
    assert_eq!(still_pending.len(), 2);
    assert!(still_pending.iter().all(|r| !r.is_synced()));

    adapter.mark_synced(&[seq1], 5_000).await?;
    let remaining = adapter.fetch_pending(10).await?;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].seq, Some(seq2));

    // Exponential backoff caps cleanly.
    assert_eq!(
        DualDbAdapter::compute_backoff_delay(0, Duration::from_secs(1), Duration::from_mins(1)),
        Duration::from_secs(1)
    );
    assert_eq!(
        DualDbAdapter::compute_backoff_delay(3, Duration::from_secs(1), Duration::from_mins(1)),
        Duration::from_secs(8)
    );
    assert_eq!(
        DualDbAdapter::compute_backoff_delay(10, Duration::from_secs(1), Duration::from_mins(1)),
        Duration::from_mins(1)
    );
    Ok(())
}

#[tokio::test]
async fn transcript_store_cte_retention_partial_batch_and_isolation()
-> Result<(), Box<dyn std::error::Error>> {
    assert!(
        DualDbAdapter::turso_transcript_retention_sql()
            .to_ascii_uppercase()
            .contains("WITH EXPIRED AS")
    );
    assert!(
        DualDbAdapter::postgres_transcript_retention_sql()
            .to_ascii_uppercase()
            .contains("WITH EXPIRED AS")
    );

    let clock = Arc::new(AtomicI64::new(1_000));
    let adapter = DualDbAdapter::open_with_clock(
        DbConfig {
            turso_path: PathBuf::from(":memory:"),
            supabase_url: None,
            supabase_max_connections: 5,
            transcript_sync_max_bytes: DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES,
        },
        Arc::new(TestClock {
            now: Arc::clone(&clock),
        }),
    )
    .await?;

    let g1 = GuildId::new(1)?;
    let g2 = GuildId::new(2)?;
    let t1 = TicketId::new(10)?;

    let mut g1_keys = Vec::new();
    for ts in [1_000_i64, 2_000, 3_000, 4_000, 10_000] {
        clock.store(ts, Ordering::Relaxed);
        let key = adapter
            .save_compressed_html(g1, t1, format!("gz-{ts}").as_bytes())
            .await?;
        g1_keys.push(key);
    }

    clock.store(1_500, Ordering::Relaxed);
    let g2_key = adapter.save_compressed_html(g2, t1, b"gz-g2").await?;

    assert_eq!(
        adapter.load_compressed_html(g1, &g1_keys[0]).await?,
        Some(b"gz-1000".to_vec())
    );
    assert_eq!(adapter.load_compressed_html(g2, &g1_keys[0]).await?, None);

    // Partial batch purge: 4 expired (< 5_000) in g1, limit = 2 -> deletes oldest 2 only!
    let purged_batch1 = adapter.purge_expired(g1, 5_000, 2).await?;
    assert_eq!(purged_batch1, 2);
    assert_eq!(adapter.load_compressed_html(g1, &g1_keys[0]).await?, None);
    assert_eq!(adapter.load_compressed_html(g1, &g1_keys[1]).await?, None);
    assert!(
        adapter
            .load_compressed_html(g1, &g1_keys[2])
            .await?
            .is_some()
    );
    assert!(
        adapter
            .load_compressed_html(g1, &g1_keys[3])
            .await?
            .is_some()
    );
    assert!(
        adapter
            .load_compressed_html(g1, &g1_keys[4])
            .await?
            .is_some()
    );
    // g2 untouched
    assert!(adapter.load_compressed_html(g2, &g2_key).await?.is_some());

    // Second pass deletes remaining 2 expired, keeps non-expired (10_000)
    let purged_batch2 = adapter.purge_expired(g1, 5_000, 10).await?;
    assert_eq!(purged_batch2, 2);
    assert_eq!(adapter.load_compressed_html(g1, &g1_keys[2]).await?, None);
    assert_eq!(adapter.load_compressed_html(g1, &g1_keys[3]).await?, None);
    assert_eq!(
        adapter.load_compressed_html(g1, &g1_keys[4]).await?,
        Some(b"gz-10000".to_vec())
    );
    Ok(())
}

#[tokio::test]
async fn cold_start_pre_open_check_and_supavisor_pool_bounds()
-> Result<(), Box<dyn std::error::Error>> {
    let opts =
        build_pg_connect_options("postgresql://postgres:pw@pooler.supabase.com:6543/postgres")?;
    assert_eq!(opts.get_port(), 6543);
    let url_str = opts.to_url_lossy();
    assert!(url_str.as_str().contains("statement-cache-capacity=0"));
    assert!(url_str.as_str().contains("sslmode=require"));

    assert!(build_pg_pool_lazy("postgresql://postgres:pw@localhost:6543/postgres", 0).is_err());
    assert!(
        build_pg_pool_lazy(
            "postgresql://postgres:pw@localhost:6543/postgres",
            MAX_SUPABASE_CONNECTIONS + 1
        )
        .is_err()
    );
    let valid_pool = build_pg_pool_lazy("postgresql://postgres:pw@localhost:6543/postgres", 5)?;
    assert_eq!(valid_pool.options().get_max_connections(), 5);

    let tmp = TempDbDir::new("nebulosa_cold_start");
    let missing_path = tmp.path.join("subdir/nebulosa.db");
    assert!(!DualDbAdapter::should_hydrate_local_db(
        PathBuf::from(":memory:").as_path()
    )?);
    assert!(DualDbAdapter::should_hydrate_local_db(&missing_path)?);

    // Pre-open check: when Supabase fails during hydration, missing_path MUST NOT be created!
    let unreachable_opts =
        build_pg_connect_options("postgresql://postgres:pw@127.0.0.1:1/postgres")?;
    let unreachable_pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_millis(150))
        .connect_lazy_with(unreachable_opts);
    let cfg = DbConfig {
        turso_path: missing_path.clone(),
        supabase_url: Some("postgresql://postgres:pw@127.0.0.1:1/postgres".to_owned()),
        supabase_max_connections: 5,
        transcript_sync_max_bytes: DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES,
    };
    let res = DualDbAdapter::hydrate_from_supabase_if_missing_with_pool(
        &cfg,
        Some(&unreachable_pool),
        100,
    )
    .await;
    assert!(res.is_err());
    assert!(
        !missing_path.exists(),
        "turso file must NOT be pre-created before hydration succeeds"
    );

    // Local-only mode when supabase_url is None does not fail hydration.
    let local_only_cfg = DbConfig {
        turso_path: missing_path.clone(),
        supabase_url: None,
        supabase_max_connections: 5,
        transcript_sync_max_bytes: DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES,
    };
    let local_outcome = DualDbAdapter::hydrate_from_supabase_if_missing(&local_only_cfg).await?;
    assert!(!local_outcome.hydrated);
    assert!(!missing_path.exists());

    // Once file exists, should_hydrate_local_db returns false.
    let _opened = DualDbAdapter::open(local_only_cfg.clone()).await?;
    assert!(missing_path.exists());
    assert!(!DualDbAdapter::should_hydrate_local_db(&missing_path)?);
    Ok(())
}

#[tokio::test]
async fn persistence_across_reopen_validation_rollback_and_chunked_mark_synced()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = TempDbDir::new("nebulosa_reopen");
    let db_path = tmp.path.join("bot.db");
    let cfg = DbConfig {
        turso_path: db_path.clone(),
        supabase_url: None,
        supabase_max_connections: 5,
        transcript_sync_max_bytes: DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES,
    };

    let g1 = GuildId::new(901)?;
    let cat_id = CategoryId::new(1)?;
    let author = UserId::new(2)?;
    let root_id = TicketId::new(10)?;
    let sub_id = TicketId::new(11)?;

    {
        let adapter = DualDbAdapter::open(cfg.clone()).await?;
        assert_eq!(adapter.turso_path(), db_path.as_path());
        assert_eq!(adapter.next_sequence(g1).await?, 1);

        // Invalid GuildConfig rolls back without emitting an outbox record.
        let mut bad_cfg = GuildConfig::new(g1);
        bad_cfg.daily_base_coins = 0;
        assert!(adapter.upsert_guild_config(&bad_cfg).await.is_err());
        assert_eq!(adapter.fetch_pending(10).await?, Vec::<OutboxRecord>::new());

        let root = Ticket::open_root(root_id, g1, cat_id, None, author, 1, "Root ticket", 1_000)?;
        adapter.create_ticket(&root).await?;
        // Duplicate PK fails cleanly without emitting extra outbox record.
        assert!(adapter.create_ticket(&root).await.is_err());

        let sub = Ticket::open_subticket(sub_id, &root, None, author, 2, "Subticket", 2_000)?;
        adapter.create_ticket(&sub).await?;

        // Missing ticket/infraction update fails without emitting outbox.
        let missing_ticket = Ticket::open_root(
            TicketId::new(999)?,
            g1,
            cat_id,
            None,
            author,
            3,
            "Missing",
            3_000,
        )?;
        assert!(adapter.update_ticket(&missing_ticket).await.is_err());

        let missing_inf = Infraction::issue(
            InfractionId::new(999)?,
            g1,
            author,
            UserId::new(3)?,
            InfractionKind::Warn,
            "nope",
            None,
            3_000,
        )?;
        assert!(adapter.update_infraction(&missing_inf).await.is_err());

        // Chunked mark_synced (>200 rows) + empty slice no-op.
        let mut seqs = Vec::with_capacity(205);
        for idx in 0..205_u32 {
            let rec = OutboxRecord::new(
                g1,
                OutboxEntity::AuditLog,
                format!("bulk-{idx}"),
                OutboxOp::Upsert,
                format!(r#"{{"idx":{idx}}}"#),
                5_000,
            )?;
            seqs.push(adapter.enqueue(&rec).await?);
        }
        adapter.mark_synced(&[], 6_000).await?;
        adapter.mark_synced(&seqs, 6_000).await?;
        assert_eq!(adapter.fetch_pending(500).await?.len(), 2);
    }

    // Re-open from disk and verify state, subticket fields, and sequence continuity.
    let reopened = DualDbAdapter::open(cfg).await?;
    assert_eq!(reopened.next_sequence(g1).await?, 2);
    let sub = reopened
        .get_ticket(g1, sub_id)
        .await?
        .ok_or("missing subticket after reopen")?;
    assert_eq!(sub.parent_ticket_id, Some(root_id));
    assert_eq!(sub.depth, 1);

    // Worker spawns and shuts down cleanly.
    let (tx, rx) = tokio::sync::watch::channel(false);
    let worker = reopened.spawn_outbox_worker(nebulosa_db::OutboxWorkerConfig::default(), rx);
    let _ = tx.send(true);
    tokio::time::timeout(Duration::from_secs(2), worker).await??;
    Ok(())
}

async fn seed_and_drain_live_pg(
    cfg: &DbConfig,
    pool: &sqlx::PgPool,
    gid: GuildId,
    uid: UserId,
    tid: TicketId,
) -> Result<(), Box<dyn std::error::Error>> {
    let mod_id = UserId::new(1_000_002)?;
    let cat_id = CategoryId::new(10)?;
    let inf_id = InfractionId::new(200)?;

    let adapter = DualDbAdapter::open(cfg.clone()).await?;
    let mut guild_cfg = GuildConfig::new(gid);
    guild_cfg.locale = Locale::Ja;
    adapter.upsert_guild_config(&guild_cfg).await?;

    let cat = TicketCategory::new(cat_id, gid, "Live Support", None, None, 0, Vec::new())?;
    adapter.upsert_category(&cat).await?;

    let seq = adapter.next_sequence(gid).await?;
    let ticket = Ticket::open_root(tid, gid, cat_id, None, uid, seq, "Live test", 10_000)?;
    adapter.create_ticket(&ticket).await?;

    let note = TicketNote::new(1, tid, gid, mod_id, "Live note", 0, 11_000)?;
    adapter.add_note(&note).await?;

    let inf = Infraction::issue(
        inf_id,
        gid,
        uid,
        mod_id,
        InfractionKind::Warn,
        "Live warn",
        None,
        12_000,
    )?;
    adapter.record_infraction(&inf).await?;

    let mut econ = MemberEconomy::new(gid, uid, 13_000);
    econ.level = u32::MAX;
    econ.daily_streak = u32::MAX;
    adapter.upsert_member_economy(&econ).await?;

    let key = adapter
        .save_compressed_html(gid, tid, b"live-transcript")
        .await?;
    assert_ne!(key, "");

    let audit = OutboxRecord::new(
        gid,
        OutboxEntity::AuditLog,
        "9001",
        OutboxOp::Upsert,
        r#"{"id":9001,"action":"live_test"}"#,
        14_000,
    )?;
    adapter.enqueue(&audit).await?;

    let outcome = adapter.drain_outbox_once(100).await?;
    assert!(outcome.synced >= 8);
    assert_eq!(
        adapter.fetch_pending(100).await?,
        Vec::<OutboxRecord>::new()
    );

    let purged = DualDbAdapter::purge_expired_postgres_transcripts(pool, gid, i64::MAX, 10).await?;
    assert_eq!(purged, 1);
    Ok(())
}

async fn cleanup_live_pg_guild(
    pool: &sqlx::PgPool,
    gid: GuildId,
) -> Result<(), Box<dyn std::error::Error>> {
    let gid_i64 = gid.to_db_i64();
    for sql in [
        "DELETE FROM audit_logs WHERE guild_id = $1",
        "DELETE FROM ticket_transcripts WHERE guild_id = $1",
        "DELETE FROM member_economy WHERE guild_id = $1",
        "DELETE FROM infractions WHERE guild_id = $1",
        "DELETE FROM ticket_notes WHERE guild_id = $1",
        "DELETE FROM tickets WHERE guild_id = $1",
        "DELETE FROM ticket_categories WHERE guild_id = $1",
        "DELETE FROM ticket_sequences WHERE guild_id = $1",
        "DELETE FROM guild_configs WHERE guild_id = $1",
    ] {
        sqlx::query(sql).bind(gid_i64).execute(pool).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires live SUPABASE_DATABASE_URL"]
async fn live_supabase_postgres_migrations_drain_retention_and_hydration()
-> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("SUPABASE_DATABASE_URL")?;
    let pool = build_pg_pool_lazy(&url, MAX_SUPABASE_CONNECTIONS)?;
    DualDbAdapter::run_postgres_migrations(&pool).await?;

    let tmp = TempDbDir::new("nebulosa_live_pg");
    let db_path = tmp.path.join("live.db");
    let cfg = DbConfig {
        turso_path: db_path.clone(),
        supabase_url: Some(url),
        supabase_max_connections: MAX_SUPABASE_CONNECTIONS,
        transcript_sync_max_bytes: DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES,
    };

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let guild_raw = 0x4000_0000_0000_0000_u64 | (u64::try_from(nanos & 0x0FFF_FFFF_FFFF_FFFF)?);
    let gid = GuildId::new(guild_raw)?;
    let uid = UserId::new(1_000_001)?;
    let tid = TicketId::new(100)?;

    seed_and_drain_live_pg(&cfg, &pool, gid, uid, tid).await?;

    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(format!("{}-wal", db_path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", db_path.display()));
    let hydrated = DualDbAdapter::hydrate_from_supabase_if_missing(&cfg).await?;
    assert!(hydrated.hydrated);
    assert!(hydrated.rows_restored >= 6);

    let reopened = DualDbAdapter::open(cfg).await?;
    assert_eq!(
        reopened.get_guild_config(gid).await?.map(|c| c.locale),
        Some(Locale::Ja)
    );
    assert_eq!(
        reopened.get_ticket(gid, tid).await?.map(|t| t.id),
        Some(tid)
    );
    assert_eq!(reopened.list_notes(gid, tid).await?.len(), 1);
    assert_eq!(
        reopened
            .get_member_economy(gid, uid)
            .await?
            .map(|e| e.level),
        Some(u32::MAX)
    );
    assert_eq!(reopened.next_sequence(gid).await?, 2);

    cleanup_live_pg_guild(&pool, gid).await?;
    Ok(())
}

#[tokio::test]
async fn audit_log_repo_roundtrips_with_outbox_payload_and_isolation()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDbDir::new("audit_logs");
    let cfg = DbConfig {
        turso_path: dir.path.join("audit.db"),
        supabase_url: None,
        supabase_max_connections: 3,
        transcript_sync_max_bytes: DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES,
    };
    let adapter = DualDbAdapter::open(cfg).await?;

    let guild_a = GuildId::new(910)?;
    let guild_b = GuildId::new(911)?;
    let actor = UserId::new(501)?;
    let target_a = UserId::new(601)?;
    let target_b = UserId::new(602)?;
    let channel = ChannelId::new(701)?;

    let e1 = AuditLogEntry {
        id: 10,
        guild_id: guild_a,
        kind: "mod.warn".to_owned(),
        actor_id: Some(actor),
        target_user_id: Some(target_a),
        channel_id: Some(channel),
        summary: "Warned member for spam".to_owned(),
        details_json: Some(r#"{"points":1}"#.to_owned()),
        created_at_epoch_ms: 1_000,
    };
    let e2 = AuditLogEntry {
        id: 11,
        guild_id: guild_a,
        kind: "channel.lock".to_owned(),
        actor_id: Some(actor),
        target_user_id: None,
        channel_id: Some(channel),
        summary: "Locked #general".to_owned(),
        details_json: None,
        created_at_epoch_ms: 2_000,
    };
    let e_other = AuditLogEntry {
        id: 12,
        guild_id: guild_b,
        kind: "voice.move".to_owned(),
        actor_id: None,
        target_user_id: Some(target_b),
        channel_id: None,
        summary: "Moved voice channel".to_owned(),
        details_json: None,
        created_at_epoch_ms: 3_000,
    };

    adapter.record_audit_log(&e1).await?;
    adapter.record_audit_log(&e2).await?;
    adapter.record_audit_log(&e_other).await?;

    let listed_a = adapter.list_audit_logs(guild_a, 10).await?;
    assert_eq!(listed_a, vec![e2.clone(), e1.clone()]);
    assert_eq!(adapter.list_audit_logs(guild_a, 1).await?, vec![e2]);
    assert_eq!(adapter.list_audit_logs(guild_b, 10).await?, vec![e_other]);

    let outbox = adapter.fetch_pending(20).await?;
    let audit_rows: Vec<_> = outbox
        .into_iter()
        .filter(|rec| rec.entity == OutboxEntity::AuditLog)
        .collect();
    assert_eq!(audit_rows.len(), 3);
    assert_eq!(audit_rows[0].op, OutboxOp::Upsert);
    let payload: serde_json::Value = serde_json::from_str(&audit_rows[0].payload_json)?;
    assert_eq!(payload["id"], 10);
    assert_eq!(payload["created_at_epoch_ms"], 1_000);

    Ok(())
}

#[tokio::test]
async fn leaderboard_sql_limit_offset_and_retention_purges_work_with_tombstones()
-> Result<(), Box<dyn std::error::Error>> {
    assert!(TURSO_MIGRATION_0002.contains("quarantined_at_epoch_ms"));
    let adapter = DualDbAdapter::open_in_memory().await?;
    let gid = GuildId::new(920)?;
    let mod_id = UserId::new(500)?;

    for i in 1_u64..=12 {
        let mut m = MemberEconomy::new(gid, UserId::new(i)?, 1_000);
        m.xp = i * 100;
        m.coins = (13 - i) * 50;
        adapter.upsert_member_economy(&m).await?;
    }

    let page1 = adapter
        .list_leaderboard(gid, LeaderboardSort::Xp, 5, 0)
        .await?;
    assert_eq!(page1.len(), 5);
    assert_eq!(page1[0].user_id, UserId::new(12)?);
    assert_eq!(page1[0].rank, Some(1));
    assert_eq!(page1[4].rank, Some(5));

    let page2 = adapter
        .list_leaderboard(gid, LeaderboardSort::Xp, 5, 5)
        .await?;
    assert_eq!(page2.len(), 5);
    assert_eq!(page2[0].user_id, UserId::new(7)?);
    assert_eq!(page2[0].rank, Some(6));

    // Active old infraction must survive; inactive old infraction must be purged.
    let active_old = Infraction::issue(
        InfractionId::new(100)?,
        gid,
        UserId::new(1)?,
        mod_id,
        InfractionKind::Warn,
        "still active",
        None,
        1_000,
    )?;
    let mut inactive_old = Infraction::issue(
        InfractionId::new(101)?,
        gid,
        UserId::new(2)?,
        mod_id,
        InfractionKind::Warn,
        "expired inactive",
        None,
        1_000,
    )?;
    inactive_old.deactivate(Some(mod_id), 2_000);
    adapter.record_infraction(&active_old).await?;
    adapter.record_infraction(&inactive_old).await?;

    let purged_inf = adapter.purge_expired_infractions(5_000, 10).await?;
    assert_eq!(purged_inf, 1);
    assert!(
        adapter
            .get_infraction(gid, InfractionId::new(100)?)
            .await?
            .is_some()
    );
    assert!(
        adapter
            .get_infraction(gid, InfractionId::new(101)?)
            .await?
            .is_none()
    );

    let old_audit = AuditLogEntry {
        id: 200,
        guild_id: gid,
        kind: "mod.warn".to_owned(),
        actor_id: Some(mod_id),
        target_user_id: None,
        channel_id: None,
        summary: "old audit".to_owned(),
        details_json: None,
        created_at_epoch_ms: 1_000,
    };
    let fresh_audit = AuditLogEntry {
        id: 201,
        created_at_epoch_ms: 9_000,
        ..old_audit.clone()
    };
    adapter.record_audit_log(&old_audit).await?;
    adapter.record_audit_log(&fresh_audit).await?;

    let purged_audit = adapter.purge_expired_audit_logs(5_000, 10).await?;
    assert_eq!(purged_audit, 1);
    assert_eq!(adapter.list_audit_logs(gid, 10).await?, vec![fresh_audit]);
    assert_eq!(adapter.quarantined_outbox_count().await?, 0);

    let pending = adapter.fetch_pending(100).await?;
    assert!(pending.iter().any(|r| {
        r.entity == OutboxEntity::Infraction && r.op == OutboxOp::Delete && r.entity_id == "101"
    }));
    assert!(pending.iter().any(|r| {
        r.entity == OutboxEntity::AuditLog && r.op == OutboxOp::Delete && r.entity_id == "200"
    }));
    Ok(())
}
