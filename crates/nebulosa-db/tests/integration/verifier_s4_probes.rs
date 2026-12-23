use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nebulosa_app::{
    ClockPort, EconomyRepo, GuildConfigRepo, ModerationRepo, OutboxRepo, TicketRepo,
    TranscriptStore,
};
use nebulosa_db::{
    DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES, DbConfig, DualDbAdapter, MAX_SUPABASE_CONNECTIONS,
    POSTGRES_MIGRATION_0001, TURSO_MIGRATION_0001, build_pg_connect_options,
};
use nebulosa_domain::{
    CategoryId, CustomFieldDef, CustomFieldStyle, GuildConfig, GuildId, Infraction, InfractionId,
    InfractionKind, LeaderboardSort, MemberEconomy, OutboxEntity, OutboxOp, Ticket, TicketCategory,
    TicketId, TicketNote, UserId,
};
use sqlx::ConnectOptions;
use sqlx::postgres::PgPoolOptions;
use tokio::task::JoinSet;

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

struct ScratchDir {
    path: PathBuf,
}

impl ScratchDir {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let seq = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{prefix}_{nanos}_{seq}"));
        let _ = std::fs::create_dir_all(&path);
        Self { path }
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[derive(Debug)]
struct FixedClock(AtomicI64);

impl ClockPort for FixedClock {
    fn now_epoch_ms(&self) -> i64 {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Copy)]
struct FixtureIds {
    g1: GuildId,
    g2: GuildId,
    cat_id: CategoryId,
    author: UserId,
    other_actor: UserId,
    ticket_id: TicketId,
    inf_id: InfractionId,
}

fn snapshot_db_bytes(db_path: &std::path::Path) -> Result<Vec<(String, Vec<u8>)>, std::io::Error> {
    let mut files = Vec::new();
    let parent = db_path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."));
    let base_name = db_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("bot.db");
    for entry in std::fs::read_dir(parent)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(base_name) {
            files.push((name, std::fs::read(entry.path())?));
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

#[tokio::test]
async fn s4_probe_turso_compat_and_schema_parity() -> Result<(), Box<dyn std::error::Error>> {
    let turso_upper = TURSO_MIGRATION_0001.to_ascii_uppercase();
    for forbidden in [
        "WITHOUT ROWID",
        "VACUUM",
        "FILTER (WHERE",
        "FILTER(WHERE",
        "SKIP LOCKED",
        "DEFER_FOREIGN_KEYS",
        "MMAP_SIZE",
        "DATA_VERSION",
    ] {
        assert!(
            !turso_upper.contains(forbidden),
            "forbidden Turso COMPAT.md construct found: {forbidden}"
        );
    }

    for table in [
        "schema_migrations",
        "guild_configs",
        "ticket_sequences",
        "ticket_categories",
        "tickets",
        "ticket_notes",
        "infractions",
        "member_economy",
        "ticket_transcripts",
        "audit_logs",
    ] {
        assert!(
            TURSO_MIGRATION_0001.contains(&format!("CREATE TABLE IF NOT EXISTS {table}")),
            "Turso missing {table}"
        );
        assert!(
            POSTGRES_MIGRATION_0001.contains(&format!("CREATE TABLE IF NOT EXISTS {table}")),
            "Postgres missing {table}"
        );
    }

    Ok(())
}

#[tokio::test]
async fn s4_probe_zero_limits_empty_blobs_boundaries_and_bounds()
-> Result<(), Box<dyn std::error::Error>> {
    let adapter = DualDbAdapter::open_in_memory().await?;
    let g_max = GuildId::new(u64::MAX)?;
    let u_high = UserId::new(1_u64 << 63)?;
    let overflow_u64 = i64::MAX.cast_unsigned() + 1;

    let mut bad_econ = MemberEconomy::new(g_max, u_high, 1_000);
    bad_econ.coins = overflow_u64;
    assert!(adapter.upsert_member_economy(&bad_econ).await.is_err());

    let mut bad_xp = MemberEconomy::new(g_max, u_high, 1_000);
    bad_xp.xp = overflow_u64;
    assert!(adapter.upsert_member_economy(&bad_xp).await.is_err());

    let mut max_u32_econ = MemberEconomy::new(g_max, u_high, 1_000);
    max_u32_econ.level = u32::MAX;
    max_u32_econ.daily_streak = u32::MAX;
    adapter.upsert_member_economy(&max_u32_econ).await?;

    assert_eq!(
        adapter.fetch_pending(0).await?,
        Vec::<nebulosa_domain::OutboxRecord>::new()
    );
    assert_eq!(
        adapter.list_expired_active(i64::MAX, 0).await?,
        Vec::<Infraction>::new()
    );
    assert_eq!(
        adapter
            .list_leaderboard(g_max, LeaderboardSort::Xp, 0, 0)
            .await?,
        Vec::<nebulosa_domain::LeaderboardEntry>::new()
    );
    assert_eq!(adapter.purge_expired(g_max, i64::MAX, 0).await?, 0);
    adapter.mark_synced(&[], 1_000).await?;

    let empty_key = adapter
        .save_compressed_html(g_max, TicketId::new(1)?, b"")
        .await?;
    assert_eq!(
        adapter.load_compressed_html(g_max, &empty_key).await?,
        Some(Vec::new())
    );

    let cid = CategoryId::new(55)?;
    let f = CustomFieldDef::new("topic", "Topic", None, true, 1, 50, CustomFieldStyle::Short)?;
    let mut cat = TicketCategory::new(cid, g_max, "Initial", None, None, 1, vec![f])?;
    adapter.upsert_category(&cat).await?;
    cat.name = "Updated".to_owned();
    adapter.upsert_category(&cat).await?;
    assert!(adapter.delete_category(g_max, cid).await?);
    assert!(!adapter.delete_category(g_max, cid).await?);

    let tid = TicketId::new(2)?;
    let n2 = TicketNote::new(2, tid, g_max, u_high, "second", 0, 5_000)?;
    let n1 = TicketNote::new(1, tid, g_max, u_high, "first", 1, 5_000)?;
    adapter.add_note(&n2).await?;
    adapter.add_note(&n1).await?;
    let notes = adapter.list_notes(g_max, tid).await?;
    assert_eq!(notes.iter().map(|n| n.id).collect::<Vec<_>>(), vec![1, 2]);

    let timed = Infraction::issue(
        InfractionId::new(99)?,
        g_max,
        u_high,
        u_high,
        InfractionKind::Mute,
        "boundary",
        Some(10),
        1_000,
    )?;
    adapter.record_infraction(&timed).await?;
    assert_eq!(
        adapter
            .list_infractions(g_max, None, None, Some(1_000))
            .await?,
        Vec::<Infraction>::new()
    );
    assert_eq!(
        adapter
            .list_infractions(g_max, None, None, Some(999))
            .await?
            .len(),
        1
    );
    assert_eq!(
        adapter.list_expired_active(10_999, 10).await?,
        Vec::<Infraction>::new()
    );
    assert_eq!(adapter.list_expired_active(11_000, 10).await?.len(), 1);
    Ok(())
}

async fn seed_baseline_state(
    cfg: &DbConfig,
    ids: FixtureIds,
) -> Result<(), Box<dyn std::error::Error>> {
    let adapter = DualDbAdapter::open(cfg.clone()).await?;
    adapter
        .upsert_guild_config(&GuildConfig::new(ids.g1))
        .await?;

    let ticket = Ticket::open_root(
        ids.ticket_id,
        ids.g1,
        ids.cat_id,
        None,
        ids.author,
        1,
        "Baseline ticket",
        1_000,
    )?;
    adapter.create_ticket(&ticket).await?;

    let note = TicketNote::new(
        1,
        ids.ticket_id,
        ids.g1,
        ids.author,
        "Initial note",
        0,
        1_500,
    )?;
    adapter.add_note(&note).await?;

    let inf = Infraction::issue(
        ids.inf_id,
        ids.g1,
        ids.author,
        ids.other_actor,
        InfractionKind::Warn,
        "Baseline warn",
        None,
        2_000,
    )?;
    adapter.record_infraction(&inf).await?;

    let seqs: Vec<u64> = adapter
        .fetch_pending(100)
        .await?
        .into_iter()
        .filter_map(|r| r.seq)
        .collect();
    adapter.mark_synced(&seqs, 3_000).await?;
    Ok(())
}

async fn run_rejected_ticket_mutations(
    adapter: &DualDbAdapter,
    ids: FixtureIds,
    overflow_u64: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    let dup_ticket = Ticket::open_root(
        ids.ticket_id,
        ids.g1,
        ids.cat_id,
        None,
        ids.author,
        1,
        "Duplicate PK",
        4_000,
    )?;
    assert!(adapter.create_ticket(&dup_ticket).await.is_err());

    let overflow_seq_ticket = Ticket::open_root(
        TicketId::new(1002)?,
        ids.g1,
        ids.cat_id,
        None,
        ids.author,
        overflow_u64,
        "Overflow sequence",
        4_000,
    )?;
    assert!(adapter.create_ticket(&overflow_seq_ticket).await.is_err());

    let missing_ticket = Ticket::open_root(
        TicketId::new(1003)?,
        ids.g2,
        ids.cat_id,
        None,
        ids.author,
        2,
        "Missing",
        4_000,
    )?;
    assert!(adapter.update_ticket(&missing_ticket).await.is_err());

    let wrong_guild_ticket = Ticket::open_root(
        ids.ticket_id,
        ids.g2,
        ids.cat_id,
        None,
        ids.author,
        1,
        "Cross guild",
        4_000,
    )?;
    assert!(adapter.update_ticket(&wrong_guild_ticket).await.is_err());
    assert!(
        !adapter
            .delete_category(ids.g1, CategoryId::new(999)?)
            .await?
    );

    let dup_note = TicketNote::new(
        1,
        ids.ticket_id,
        ids.g1,
        ids.author,
        "Duplicate note",
        1,
        4_000,
    )?;
    assert!(adapter.add_note(&dup_note).await.is_err());

    let overflow_note = TicketNote::new(
        overflow_u64,
        ids.ticket_id,
        ids.g1,
        ids.author,
        "Overflow note id",
        1,
        4_000,
    )?;
    assert!(adapter.add_note(&overflow_note).await.is_err());

    assert!(
        !adapter
            .delete_note(ids.g1, ids.ticket_id, 1, ids.other_actor)
            .await?
    );
    assert!(
        !adapter
            .delete_note(ids.g2, ids.ticket_id, 1, ids.author)
            .await?
    );
    assert!(
        !adapter
            .delete_note(ids.g1, ids.ticket_id, 999, ids.author)
            .await?
    );
    assert!(
        adapter
            .delete_note(ids.g1, ids.ticket_id, overflow_u64, ids.author)
            .await
            .is_err()
    );
    Ok(())
}

async fn run_rejected_config_mod_econ_mutations(
    adapter: &DualDbAdapter,
    ids: FixtureIds,
    overflow_u64: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut bad_cfg = GuildConfig::new(ids.g1);
    bad_cfg.daily_base_coins = 0;
    assert!(adapter.upsert_guild_config(&bad_cfg).await.is_err());

    let dup_inf = Infraction::issue(
        ids.inf_id,
        ids.g1,
        ids.author,
        ids.other_actor,
        InfractionKind::Warn,
        "Dup inf",
        None,
        4_000,
    )?;
    assert!(adapter.record_infraction(&dup_inf).await.is_err());

    let mut overflow_dur_inf = Infraction::issue(
        InfractionId::new(2002)?,
        ids.g1,
        ids.author,
        ids.other_actor,
        InfractionKind::Mute,
        "Overflow mute",
        Some(60),
        4_000,
    )?;
    overflow_dur_inf.duration_secs = Some(overflow_u64);
    assert!(adapter.record_infraction(&overflow_dur_inf).await.is_err());

    let wrong_guild_inf = Infraction::issue(
        ids.inf_id,
        ids.g2,
        ids.author,
        ids.other_actor,
        InfractionKind::Warn,
        "Wrong guild",
        None,
        4_000,
    )?;
    assert!(adapter.update_infraction(&wrong_guild_inf).await.is_err());

    let mut overflow_coins = MemberEconomy::new(ids.g1, ids.author, 4_000);
    overflow_coins.coins = overflow_u64;
    assert!(
        adapter
            .upsert_member_economy(&overflow_coins)
            .await
            .is_err()
    );

    assert_eq!(adapter.purge_expired(ids.g1, i64::MAX, 10).await?, 0);
    assert!(
        adapter.fetch_pending(100).await?.is_empty(),
        "rejected mutations leaked pending outbox rows!"
    );
    Ok(())
}

#[tokio::test]
async fn s4_probe_rejected_mutations_preserve_byte_identical_db_and_zero_outbox()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = ScratchDir::new("nebulosa_byte_invariant");
    let db_path = dir.path.join("state.db");
    let cfg = DbConfig {
        turso_path: db_path.clone(),
        supabase_url: None,
        supabase_max_connections: 5,
        transcript_sync_max_bytes: DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES,
    };

    let ids = FixtureIds {
        g1: GuildId::new(100)?,
        g2: GuildId::new(200)?,
        cat_id: CategoryId::new(10)?,
        author: UserId::new(501)?,
        other_actor: UserId::new(502)?,
        ticket_id: TicketId::new(1001)?,
        inf_id: InfractionId::new(2001)?,
    };
    let overflow_u64 = i64::MAX.cast_unsigned() + 1;

    seed_baseline_state(&cfg, ids).await?;
    let baseline_bytes = snapshot_db_bytes(&db_path)?;
    assert_ne!(baseline_bytes, Vec::<(String, Vec<u8>)>::new());

    {
        let adapter = DualDbAdapter::open(cfg).await?;
        run_rejected_ticket_mutations(&adapter, ids, overflow_u64).await?;
        run_rejected_config_mod_econ_mutations(&adapter, ids, overflow_u64).await?;
    }

    let after_bytes = snapshot_db_bytes(&db_path)?;
    assert_eq!(
        baseline_bytes, after_bytes,
        "local Turso database files changed bytes after rejected/no-op operations!"
    );
    Ok(())
}

async fn run_concurrent_worker(
    adapter: DualDbAdapter,
    g1: GuildId,
    cat: CategoryId,
    mod_id: UserId,
    user_a: UserId,
    user_b: UserId,
    idx: u64,
) -> Result<u64, Box<dyn std::error::Error + Send + Sync>> {
    let idx_signed = i64::try_from(idx)?;
    let inf = Infraction::issue(
        InfractionId::new(idx)?,
        g1,
        user_a,
        mod_id,
        InfractionKind::Warn,
        format!("warn-{idx}"),
        None,
        10_000 + idx_signed * 10,
    )?;
    adapter.record_infraction(&inf).await?;

    let uid = if idx.is_multiple_of(2) {
        user_a
    } else {
        user_b
    };
    let mut econ = MemberEconomy::new(g1, uid, 20_000 + idx_signed);
    econ.coins = idx * 10;
    econ.xp = idx * 50;
    adapter.upsert_member_economy(&econ).await?;

    let seq = adapter.next_sequence(g1).await?;
    let ticket = Ticket::open_root(
        TicketId::new(100 + idx)?,
        g1,
        cat,
        None,
        user_a,
        seq,
        format!("Ticket {seq}"),
        30_000 + idx_signed,
    )?;
    adapter.create_ticket(&ticket).await?;
    Ok(seq)
}

#[tokio::test]
async fn s4_probe_concurrent_interleaved_writes_and_sync_seq_monotonicity()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = ScratchDir::new("nebulosa_concurrent");
    let db_path = dir.path.join("concurrent.db");
    let adapter = DualDbAdapter::open(DbConfig {
        turso_path: db_path.clone(),
        supabase_url: None,
        supabase_max_connections: 5,
        transcript_sync_max_bytes: DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES,
    })
    .await?;

    let g1 = GuildId::new(777)?;
    let cat = CategoryId::new(1)?;
    let mod_id = UserId::new(888)?;
    let user_a = UserId::new(101)?;
    let user_b = UserId::new(102)?;

    let mut set = JoinSet::new();
    for idx in 1_u64..=12 {
        set.spawn(run_concurrent_worker(
            adapter.clone(),
            g1,
            cat,
            mod_id,
            user_a,
            user_b,
            idx,
        ));
    }
    for _ in 0..8 {
        let ad = adapter.clone();
        set.spawn(async move {
            let _ = ad.list_active_tickets(g1).await?;
            let _ = ad.list_leaderboard(g1, LeaderboardSort::Xp, 10, 0).await?;
            let _ = ad.fetch_pending(50).await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(0)
        });
    }

    let mut ticket_seqs = Vec::new();
    while let Some(res) = set.join_next().await {
        let seq = res?.map_err(|e| format!("concurrent task failed: {e}"))?;
        if seq > 0 {
            ticket_seqs.push(seq);
        }
    }
    ticket_seqs.sort_unstable();
    assert_eq!(ticket_seqs, (1..=12).collect::<Vec<_>>());

    let mut t1 = adapter
        .get_ticket(g1, TicketId::new(101)?)
        .await?
        .ok_or("missing ticket 101")?;
    t1.claim(mod_id)?;
    adapter.update_ticket(&t1).await?;
    t1.transfer(user_b)?;
    adapter.update_ticket(&t1).await?;
    adapter.update_ticket(&t1).await?;

    let pending = adapter.fetch_pending(200).await?;
    assert_eq!(pending.len(), 12 * 3 + 3);
    assert!(pending.windows(2).all(|w| w[1].seq > w[0].seq));

    let t1_seqs: Vec<u64> = pending
        .iter()
        .filter(|r| r.entity == OutboxEntity::Ticket && r.entity_id == "101")
        .filter_map(|r| r.seq)
        .collect();
    assert_eq!(t1_seqs.len(), 4);
    assert!(t1_seqs.windows(2).all(|w| w[1] > w[0]));
    drop(adapter);

    let db = turso::Builder::new_local(db_path.to_str().ok_or("utf8")?)
        .build()
        .await?;
    let conn = db.connect()?;
    let mut rows = conn
        .query(
            "SELECT sync_seq FROM tickets WHERE guild_id = ?1 AND id = ?2",
            (g1.to_db_i64(), TicketId::new(101)?.to_db_i64()),
        )
        .await?;
    let row = rows.next().await?.ok_or("missing ticket row")?;
    let stored_sync_seq = u64::try_from(row.get::<i64>(0)?)?;
    assert_eq!(stored_sync_seq, *t1_seqs.last().ok_or("empty")?);
    Ok(())
}

#[tokio::test]
async fn s4_probe_cte_retention_multi_guild_identical_timestamps_and_boundary()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = ScratchDir::new("nebulosa_cte_ties");
    let db_path = dir.path.join("retention.db");
    let clock = Arc::new(FixedClock(AtomicI64::new(1_000)));
    let adapter = DualDbAdapter::open_with_clock(
        DbConfig {
            turso_path: db_path,
            supabase_url: None,
            supabase_max_connections: 5,
            transcript_sync_max_bytes: DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES,
        },
        clock.clone(),
    )
    .await?;

    let g1 = GuildId::new(1)?;
    let g2 = GuildId::new(2)?;
    let g3 = GuildId::new(3)?;
    let t1 = TicketId::new(10)?;

    let mut g1_at_1000 = Vec::new();
    clock.0.store(1_000, Ordering::Relaxed);
    g1_at_1000.push(adapter.save_compressed_html(g1, t1, b"g1-1").await?);
    let g2_a = adapter.save_compressed_html(g2, t1, b"g2-1").await?;
    g1_at_1000.push(adapter.save_compressed_html(g1, t1, b"g1-2").await?);
    clock.0.store(500, Ordering::Relaxed);
    let g3_old = adapter.save_compressed_html(g3, t1, b"g3-old").await?;
    clock.0.store(1_000, Ordering::Relaxed);
    g1_at_1000.push(adapter.save_compressed_html(g1, t1, b"g1-3").await?);
    let g2_b = adapter.save_compressed_html(g2, t1, b"g2-2").await?;
    g1_at_1000.push(adapter.save_compressed_html(g1, t1, b"g1-4").await?);
    g1_at_1000.push(adapter.save_compressed_html(g1, t1, b"g1-5").await?);

    clock.0.store(2_000, Ordering::Relaxed);
    let g1_boundary = adapter.save_compressed_html(g1, t1, b"g1-boundary").await?;

    let deleted = adapter.purge_expired(g1, 2_000, 3).await?;
    assert_eq!(deleted, 3);

    for key in &g1_at_1000[..3] {
        assert_eq!(adapter.load_compressed_html(g1, key).await?, None);
    }
    for key in &g1_at_1000[3..] {
        assert!(adapter.load_compressed_html(g1, key).await?.is_some());
    }
    assert!(
        adapter
            .load_compressed_html(g1, &g1_boundary)
            .await?
            .is_some()
    );
    assert!(adapter.load_compressed_html(g2, &g2_a).await?.is_some());
    assert!(adapter.load_compressed_html(g2, &g2_b).await?.is_some());
    assert!(adapter.load_compressed_html(g3, &g3_old).await?.is_some());

    let delete_keys: BTreeSet<String> = adapter
        .fetch_pending(100)
        .await?
        .into_iter()
        .filter(|r| r.entity == OutboxEntity::TranscriptMetadata && r.op == OutboxOp::Delete)
        .map(|r| r.entity_id)
        .collect();
    let expected_keys: BTreeSet<String> = g1_at_1000[..3].iter().cloned().collect();
    assert_eq!(delete_keys, expected_keys);
    Ok(())
}

#[tokio::test]
async fn s4_probe_post_hydration_transcript_storage_key_collision()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = ScratchDir::new("nebulosa_hydrate_transcript_bug");
    let db_path = dir.path.join("hydrated_transcripts.db");
    let path_str = db_path.to_str().ok_or("utf8")?;

    let surviving_key = {
        let orig = DualDbAdapter::open(DbConfig {
            turso_path: dir.path.join("orig.db"),
            supabase_url: None,
            supabase_max_connections: 5,
            transcript_sync_max_bytes: DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES,
        })
        .await?;
        let g1 = GuildId::new(1)?;
        let t1 = TicketId::new(10)?;
        let k1 = orig.save_compressed_html(g1, t1, b"first").await?;
        let k2 = orig.save_compressed_html(g1, t1, b"second").await?;
        assert_eq!(k1, "transcripts/1/10/1");
        assert_eq!(k2, "transcripts/1/10/2");
        k2
    };

    {
        let init = DualDbAdapter::open(DbConfig {
            turso_path: db_path.clone(),
            supabase_url: None,
            supabase_max_connections: 5,
            transcript_sync_max_bytes: DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES,
        })
        .await?;
        drop(init);

        let db = turso::Builder::new_local(path_str).build().await?;
        let conn = db.connect()?;
        conn.execute(
            "INSERT INTO ticket_transcripts \
             (guild_id, ticket_id, storage_key, html_gzip, byte_len, created_at_epoch_ms, sync_seq) \
             VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6)",
            (1_i64, 10_i64, surviving_key.as_str(), 6_i64, 2_000_i64, 2_i64),
        )
        .await?;
        conn.execute(
            "INSERT INTO sync_outbox \
             (seq, guild_id, entity_type, entity_id, op, payload_json, created_at_epoch_ms, synced_at_epoch_ms) \
             VALUES (2, 1, 'guild_config', '__hydration_watermark__', 'upsert', '{}', 2000, 2000)",
            (),
        )
        .await?;
        conn.execute("DELETE FROM sync_outbox WHERE seq = 2", ())
            .await?;
    }

    let hydrated_adapter = DualDbAdapter::open(DbConfig {
        turso_path: db_path,
        supabase_url: None,
        supabase_max_connections: 5,
        transcript_sync_max_bytes: DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES,
    })
    .await?;

    hydrated_adapter
        .save_compressed_html(GuildId::new(1)?, TicketId::new(10)?, b"third")
        .await?;
    Ok(())
}

#[tokio::test]
async fn s4_probe_supavisor_options_and_pre_open_directory_invariant()
-> Result<(), Box<dyn std::error::Error>> {
    let opts = build_pg_connect_options(
        "postgresql://postgres:pw@aws-0-us.pooler.supabase.com:6543/postgres?sslmode=disable",
    )?;
    let url = opts.to_url_lossy();
    assert!(url.as_str().contains("statement-cache-capacity=0"));
    assert!(url.as_str().contains("sslmode=require"));

    assert!(
        DbConfig {
            turso_path: PathBuf::from(":memory:"),
            supabase_url: None,
            supabase_max_connections: 0,
            transcript_sync_max_bytes: DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES,
        }
        .validate()
        .is_err()
    );
    assert!(
        DbConfig {
            turso_path: PathBuf::from(":memory:"),
            supabase_url: None,
            supabase_max_connections: MAX_SUPABASE_CONNECTIONS + 1,
            transcript_sync_max_bytes: DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES,
        }
        .validate()
        .is_err()
    );

    let dir = ScratchDir::new("nebulosa_preopen_dir");
    let nested_dir = dir.path.join("never_created_parent");
    let db_path = nested_dir.join("nebulosa.db");
    let empty_file = dir.path.join("zero_byte.db");
    std::fs::write(&empty_file, b"")?;

    assert!(DualDbAdapter::should_hydrate_local_db(&db_path)?);
    assert!(!DualDbAdapter::should_hydrate_local_db(&empty_file)?);

    let unreachable_pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_millis(120))
        .connect_lazy_with(build_pg_connect_options(
            "postgresql://postgres:pw@127.0.0.1:1/postgres",
        )?);
    let cfg = DbConfig {
        turso_path: db_path.clone(),
        supabase_url: Some("postgresql://postgres:pw@127.0.0.1:1/postgres".to_owned()),
        supabase_max_connections: 5,
        transcript_sync_max_bytes: DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES,
    };

    let err = DualDbAdapter::hydrate_from_supabase_if_missing_with_pool(
        &cfg,
        Some(&unreachable_pool),
        10,
    )
    .await;
    assert!(err.is_err());
    assert!(!db_path.exists());
    assert!(
        !nested_dir.exists(),
        "parent dir must not be created before Postgres snapshot succeeds"
    );
    Ok(())
}
