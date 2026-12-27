//! Integration tests for the full schema migration set (`/migrations`).
//!
//! Each test spins up a fresh ephemeral Postgres via `testcontainers`
//! (CLAUDE.md Testing posture: real Postgres, no mocks, a fresh per-test
//! container so there is no fixture pollution between tests), applies every
//! migration with `sqlx::migrate!`, and asserts:
//! - the instrument seed lands ~150+ rows (docs/design.md: "Instrument seed
//!   (~150 standard instruments)"),
//! - partial unique indexes behave as designed: a duplicate *live* row is
//!   rejected, but a duplicate that includes a soft-deleted row is allowed
//!   (docs/design.md: "Unique constraints... as partial unique indexes `WHERE
//!   deleted_at IS NULL`").

use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, ImageExt};
use testcontainers_modules::postgres::Postgres;
use uuid::Uuid;

/// A fresh ephemeral Postgres container with every migration applied. The
/// container is owned here and stopped when the struct is dropped at the end
/// of each test, so tests share no state.
struct TestDb {
    // Held only to keep the container alive for the duration of the test;
    // dropping it stops and removes the container.
    _container: ContainerAsync<Postgres>,
    pool: PgPool,
}

impl TestDb {
    /// Starts a Postgres container, connects, and runs every migration in
    /// `/migrations` against it.
    async fn create_and_migrate() -> Self {
        let container = Postgres::default()
            .with_tag("16-alpine")
            .start()
            .await
            .expect("failed to start postgres container");

        let host = container
            .get_host()
            .await
            .expect("failed to get container host");
        let port = container
            .get_host_port_ipv4(5432)
            .await
            .expect("failed to get container port");
        let url = format!("postgres://postgres:postgres@{host}:{port}/postgres");

        let pool = PgPoolOptions::new()
            .max_connections(5)
            .acquire_timeout(std::time::Duration::from_secs(10))
            .connect(&url)
            .await
            .expect("failed to connect to container postgres");

        sqlx::migrate!("../migrations")
            .run(&pool)
            .await
            .expect("migrations should apply cleanly to a fresh database");

        Self {
            _container: container,
            pool,
        }
    }

    fn pool(&self) -> &PgPool {
        &self.pool
    }
}

/// Creates a minimal Organization row, returning its id. Several
/// unique-constraint tests below need a parent Organization to satisfy FKs.
async fn seed_organization(pool: &PgPool) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query!(
        r#"INSERT INTO organization (id, name, slug) VALUES ($1, 'Test Orchestra', $2)"#,
        id,
        format!("test-orchestra-{id}")
    )
    .execute(pool)
    .await
    .expect("insert organization");
    id
}

#[tokio::test]
async fn migrations_apply_cleanly_and_are_idempotent() {
    let db = TestDb::create_and_migrate().await;

    // Re-running the same migration set against an already-migrated
    // database must be a no-op, not an error (docs/design.md acceptance
    // criterion: "Re-running migrations is idempotent").
    sqlx::migrate!("../migrations")
        .run(db.pool())
        .await
        .expect("re-running migrations should be idempotent");
}

#[tokio::test]
async fn instrument_seed_has_at_least_150_rows() {
    let db = TestDb::create_and_migrate().await;
    let pool = db.pool();

    let count: i64 = sqlx::query_scalar!(r#"SELECT count(*) FROM instrument"#)
        .fetch_one(pool)
        .await
        .expect("count instruments")
        .unwrap_or(0);

    assert!(
        count >= 150,
        "expected at least 150 seeded instruments, found {count}"
    );

    // Spot-check that every standard family is represented.
    let families: Vec<String> =
        sqlx::query_scalar!(r#"SELECT DISTINCT family FROM instrument ORDER BY family"#)
            .fetch_all(pool)
            .await
            .expect("distinct families");
    for expected in [
        "brass",
        "keyboard",
        "other",
        "percussion",
        "strings",
        "voice",
        "woodwind",
    ] {
        assert!(
            families.iter().any(|f| f == expected),
            "expected family {expected} to be represented, got {families:?}"
        );
    }
}

#[tokio::test]
async fn instrument_key_unique_index_rejects_duplicates() {
    let db = TestDb::create_and_migrate().await;
    let pool = db.pool();

    // `trumpet_bb` already exists from the seed; inserting it again must
    // violate the unique index on `instrument.key`.
    let result = sqlx::query!(
        r#"INSERT INTO instrument (id, key, display_name, family) VALUES ($1, 'trumpet_bb', 'Duplicate Trumpet', 'brass')"#,
        Uuid::now_v7()
    )
    .execute(pool)
    .await;

    assert!(
        result.is_err(),
        "duplicate instrument.key should be rejected"
    );
}

#[tokio::test]
async fn organization_slug_partial_unique_index_behaves_correctly() {
    let db = TestDb::create_and_migrate().await;
    let pool = db.pool();

    let id1 = Uuid::now_v7();
    sqlx::query!(
        r#"INSERT INTO organization (id, name, slug) VALUES ($1, 'Orchestra One', 'shared-slug')"#,
        id1
    )
    .execute(pool)
    .await
    .expect("first insert should succeed");

    // A second *live* row with the same slug must be rejected.
    let dup = sqlx::query!(
        r#"INSERT INTO organization (id, name, slug) VALUES ($1, 'Orchestra Two', 'shared-slug')"#,
        Uuid::now_v7()
    )
    .execute(pool)
    .await;
    assert!(
        dup.is_err(),
        "duplicate live organization.slug should be rejected"
    );
}

#[tokio::test]
async fn arrangement_slug_partial_unique_index_allows_duplicate_after_soft_delete() {
    let db = TestDb::create_and_migrate().await;
    let pool = db.pool();
    let org_id = seed_organization(pool).await;

    let arr1 = Uuid::now_v7();
    sqlx::query!(
        r#"INSERT INTO arrangement (id, organization_id, title, slug) VALUES ($1, $2, 'Symphony No. 5', 'symphony-5')"#,
        arr1,
        org_id
    )
    .execute(pool)
    .await
    .expect("first arrangement insert should succeed");

    // A second *live* row with the same (organization_id, slug) is rejected.
    let dup = sqlx::query!(
        r#"INSERT INTO arrangement (id, organization_id, title, slug) VALUES ($1, $2, 'Symphony No. 5 (dup)', 'symphony-5')"#,
        Uuid::now_v7(),
        org_id
    )
    .execute(pool)
    .await;
    assert!(
        dup.is_err(),
        "duplicate live (organization_id, slug) should be rejected"
    );

    // Soft-delete the first row...
    sqlx::query!(
        r#"UPDATE arrangement SET deleted_at = now() WHERE id = $1"#,
        arr1
    )
    .execute(pool)
    .await
    .expect("soft delete should succeed");

    // ...now a new live row with the same slug is allowed, since the
    // partial unique index only applies `WHERE deleted_at IS NULL`.
    let after_delete = sqlx::query!(
        r#"INSERT INTO arrangement (id, organization_id, title, slug) VALUES ($1, $2, 'Symphony No. 5 (re-added)', 'symphony-5')"#,
        Uuid::now_v7(),
        org_id
    )
    .execute(pool)
    .await;
    assert!(
        after_delete.is_ok(),
        "a duplicate slug should be allowed once the original is soft-deleted: {after_delete:?}"
    );
}

#[tokio::test]
async fn file_unique_indexes_distinguish_voice_files_from_score_files() {
    let db = TestDb::create_and_migrate().await;
    let pool = db.pool();
    let org_id = seed_organization(pool).await;

    let arr_id = Uuid::now_v7();
    sqlx::query!(
        r#"INSERT INTO arrangement (id, organization_id, title, slug) VALUES ($1, $2, 'Test Piece', 'test-piece')"#,
        arr_id,
        org_id
    )
    .execute(pool)
    .await
    .expect("insert arrangement");

    let instrument_id: Uuid =
        sqlx::query_scalar!(r#"SELECT id FROM instrument WHERE key = 'flute'"#)
            .fetch_one(pool)
            .await
            .expect("seeded flute instrument should exist");

    let voice_id = Uuid::now_v7();
    sqlx::query!(
        r#"WITH v AS (
               INSERT INTO voice (id, arrangement_id, name, slug)
               VALUES ($1, $2, 'Flute 1', 'flute-1') RETURNING id
           )
           INSERT INTO voice_instrument (voice_id, instrument_id, position)
           SELECT id, $3, 1 FROM v"#,
        voice_id,
        arr_id,
        instrument_id
    )
    .execute(pool)
    .await
    .expect("insert voice");

    // Two full-score files (voice_id IS NULL) with the same (name, format)
    // must collide on `file_score_file_key`.
    sqlx::query!(
        r#"INSERT INTO file (id, arrangement_id, voice_id, name, format, mime_type) VALUES ($1, $2, NULL, 'full-score', 'pdf', 'application/pdf')"#,
        Uuid::now_v7(),
        arr_id
    )
    .execute(pool)
    .await
    .expect("first score file insert should succeed");

    let dup_score = sqlx::query!(
        r#"INSERT INTO file (id, arrangement_id, voice_id, name, format, mime_type) VALUES ($1, $2, NULL, 'full-score', 'pdf', 'application/pdf')"#,
        Uuid::now_v7(),
        arr_id
    )
    .execute(pool)
    .await;
    assert!(
        dup_score.is_err(),
        "duplicate full-score (arrangement_id, name, format) should be rejected"
    );

    // A voice file (voice_id IS NOT NULL) with the *same* name/format as the
    // score file above must be allowed -- the two partial indexes are
    // independent because Postgres treats voice_id IS NULL vs IS NOT NULL
    // as disjoint partitions.
    let voice_file = sqlx::query!(
        r#"INSERT INTO file (id, arrangement_id, voice_id, name, format, mime_type) VALUES ($1, $2, $3, 'full-score', 'pdf', 'application/pdf')"#,
        Uuid::now_v7(),
        arr_id,
        voice_id
    )
    .execute(pool)
    .await;
    assert!(
        voice_file.is_ok(),
        "a voice file may share (name, format) with a score file: {voice_file:?}"
    );

    // But a second voice file on the *same* voice with the same name/format
    // collides on `file_voice_file_key`.
    let dup_voice_file = sqlx::query!(
        r#"INSERT INTO file (id, arrangement_id, voice_id, name, format, mime_type) VALUES ($1, $2, $3, 'full-score', 'pdf', 'application/pdf')"#,
        Uuid::now_v7(),
        arr_id,
        voice_id
    )
    .execute(pool)
    .await;
    assert!(
        dup_voice_file.is_err(),
        "duplicate (arrangement_id, voice_id, name, format) should be rejected"
    );
}

#[tokio::test]
async fn tower_sessions_table_exists_and_is_writable() {
    let db = TestDb::create_and_migrate().await;
    let pool = db.pool();

    // Smoke-check the adopted tower-sessions-sqlx-store schema: write then
    // read a row directly (mirrors what `PostgresStore` does internally),
    // without joining it to any domain table (docs/design.md infra-pluggability
    // rule: treat it as an opaque K/V store).
    sqlx::query!(
        r#"INSERT INTO tower_sessions.session (id, data, expiry_date) VALUES ('test-session-id', '\x00', now() + interval '1 hour')"#
    )
    .execute(pool)
    .await
    .expect("insert into tower_sessions.session should succeed");

    let count: i64 = sqlx::query_scalar!(
        r#"SELECT count(*) FROM tower_sessions.session WHERE id = 'test-session-id'"#
    )
    .fetch_one(pool)
    .await
    .expect("count session rows")
    .unwrap_or(0);
    assert_eq!(count, 1);
}

/// Production startup (`AppState::connect`, shared by the server and the
/// `create-admin` CLI) must bring an empty database up to the full schema —
/// issue #87, where nothing outside the tests ever ran the migrations — and
/// a second start against the now-current schema must be a no-op.
#[tokio::test]
async fn startup_migrates_an_empty_database_and_restarting_is_a_no_op() {
    use lied::config::{AppConfig, Secret};
    use lied::state::{AppState, MIGRATOR};

    let container = Postgres::default()
        .with_tag("16-alpine")
        .start()
        .await
        .expect("failed to start postgres container");
    let host = container.get_host().await.expect("container host");
    let port = container
        .get_host_port_ipv4(5432)
        .await
        .expect("container port");
    let url = format!("postgres://postgres:postgres@{host}:{port}/postgres");

    let config = || AppConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        database_url: Secret::from(url.clone()),
        s3_endpoint: "http://localhost:9000".to_string(),
        s3_bucket: "lied-test".to_string(),
        s3_access_key_id: Secret::from("test".to_string()),
        s3_secret_access_key: Secret::from("test".to_string()),
        s3_region: "us-east-1".to_string(),
        s3_version_retention_days: 30,
        jwt_signing_key: Secret::from("test-signing-key-material-for-startup".to_string()),
        jwt_lifetime_days: 30,
        max_upload_bytes: 1,
        max_request_bytes: 256 * 1024,
        max_files_per_voice: 1,
        max_arrangements_per_org: None,
        max_page_size: 200,
        default_page_size: 50,
        ratelimit_auth_per_min: 120,
        ratelimit_anon_per_min: 20,
        ratelimit_login_per_min: 10,
        metrics_enabled: false,
        docs_enabled: true,
        tracing_pretty: false,
        secure_cookies: false,
    };

    let applied = |pool: PgPool| async move {
        sqlx::query_scalar::<_, i64>(r#"SELECT count(*) FROM _sqlx_migrations WHERE success"#)
            .fetch_one(&pool)
            .await
            .expect("migration ledger exists")
    };

    let state = AppState::connect(config())
        .await
        .expect("startup migrates an empty database");
    let expected = MIGRATOR.iter().count() as i64;
    assert_eq!(applied(state.db.clone()).await, expected);
    // The schema is really there, seed included.
    let instruments: i64 = sqlx::query_scalar("SELECT count(*) FROM instrument")
        .fetch_one(&state.db)
        .await
        .expect("instrument table exists");
    assert!(instruments > 100, "instrument seed applied");

    let restarted = AppState::connect(config())
        .await
        .expect("starting against a current schema succeeds");
    assert_eq!(applied(restarted.db.clone()).await, expected);
}

/// #102 replaces `collection_item.index` with `position` + `label`. Data
/// written before it must come through: live positions dense, labels as
/// the old numbers (a program's equal to its positions), a number the label
/// format cannot hold replaced by the next free ones, removed rows keeping a
/// label to try on restore, and a wide book widened to four digits.
#[tokio::test]
async fn collection_numbering_migration_carries_old_numbers_over() {
    let container = Postgres::default()
        .with_tag("16-alpine")
        .start()
        .await
        .expect("start postgres");
    let port = container.get_host_port_ipv4(5432).await.expect("port");
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&format!(
            "postgres://postgres:postgres@127.0.0.1:{port}/postgres"
        ))
        .await
        .expect("connect");

    // Everything up to the migration before #102.
    let mut before = sqlx::migrate!("../migrations");
    before.migrations = before
        .migrations
        .iter()
        .filter(|m| m.version < 26)
        .cloned()
        .collect::<Vec<_>>()
        .into();
    before.run(&pool).await.expect("migrate to 25");

    let org = Uuid::now_v7();
    sqlx::query("INSERT INTO organization (id, name, slug) VALUES ($1, 'O', 'o')")
        .bind(org)
        .execute(&pool)
        .await
        .unwrap();
    let mut arrangement = 0;
    let mut next_arrangement = || {
        arrangement += 1;
        arrangement
    };
    // (collection type, [(index, removed)])
    let collections: [(&str, &[(i32, bool)]); 3] = [
        ("program", &[(1, false), (3, false), (2, true)]),
        (
            "standing",
            &[(2, false), (5, false), (20_000, false), (7, true)],
        ),
        ("standing", &[(1, false), (1200, false)]),
    ];
    let mut ids = Vec::new();
    for (n, (kind, items)) in collections.iter().enumerate() {
        let coll = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO collection (id, organization_id, name, slug, type) VALUES ($1, $2, $3, $3, $4)",
        )
        .bind(coll)
        .bind(org)
        .bind(format!("c{n}"))
        .bind(kind)
        .execute(&pool)
        .await
        .unwrap();
        for (index, removed) in items.iter() {
            let arr = Uuid::now_v7();
            sqlx::query(
                "INSERT INTO arrangement (id, organization_id, title, slug, status) \
                 VALUES ($1, $2, $3, $3, 'active')",
            )
            .bind(arr)
            .bind(org)
            .bind(format!("a{}", next_arrangement()))
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO collection_item (id, collection_id, arrangement_id, index, deleted_at) \
                 VALUES ($1, $2, $3, $4, CASE WHEN $5 THEN now() END)",
            )
            .bind(Uuid::now_v7())
            .bind(coll)
            .bind(arr)
            .bind(index)
            .bind(removed)
            .execute(&pool)
            .await
            .unwrap();
        }
        ids.push(coll);
    }

    sqlx::migrate!("../migrations")
        .run(&pool)
        .await
        .expect("the numbering migration applies to existing data");

    let rows = |coll: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (i32, String, bool)>(
                "SELECT position, label, deleted_at IS NOT NULL FROM collection_item \
                 WHERE collection_id = $1 ORDER BY deleted_at IS NOT NULL, position",
            )
            .bind(coll)
            .fetch_all(&pool)
            .await
            .unwrap()
        }
    };
    let width = |coll: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i16>("SELECT number_width FROM collection WHERE id = $1")
                .bind(coll)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    let owned = |rows: &[(i32, &str, bool)]| {
        rows.iter()
            .map(|(p, l, d)| (*p, l.to_string(), *d))
            .collect::<Vec<_>>()
    };

    // The program: dense positions, labels = positions; its removed piece
    // keeps its old number as the place to come back to.
    assert_eq!(
        rows(ids[0]).await,
        owned(&[(1, "1", false), (2, "2", false), (2, "2", true)])
    );
    // The standing book keeps its numbers and gaps; 20000 cannot be a label
    // and becomes the next number after the highest legal one.
    assert_eq!(
        rows(ids[1]).await,
        owned(&[
            (1, "2", false),
            (2, "5", false),
            (3, "6", false),
            (7, "7", true)
        ])
    );
    assert_eq!(width(ids[1]).await, 3);
    // A book numbered past 999 gets four-digit folder names.
    assert_eq!(
        rows(ids[2]).await,
        owned(&[(1, "1", false), (2, "1200", false)])
    );
    assert_eq!(width(ids[2]).await, 4);
}

/// Applied migrations never change, comments included (#111). sqlx stores
/// each migration's SHA-384 when it applies it and, since the server
/// migrates on start (#87), refuses to start against a database whose
/// applied migration no longer matches. Every test here migrates a fresh
/// database, so nothing else would notice: this pins the checksums in
/// `tests/migration_checksums.txt`.
#[test]
fn applied_migrations_are_never_edited() {
    let manifest = include_str!("migration_checksums.txt");
    let pinned: std::collections::BTreeMap<i64, &str> = manifest
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .map(|line| {
            let (version, checksum) = line.split_once(' ').expect("`<version> <sha384>`");
            (version.parse().expect("numeric version"), checksum.trim())
        })
        .collect();
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let current: std::collections::BTreeMap<i64, String> = lied::state::MIGRATOR
        .iter()
        .map(|m| (m.version, hex(&m.checksum)))
        .collect();

    for (version, checksum) in &pinned {
        match current.get(version) {
            None => panic!("migration {version:04} was removed; applied migrations must stay"),
            Some(now) => assert_eq!(
                now, checksum,
                "migration {version:04} was edited after it was committed; databases that \
                 applied it will refuse to start. Restore it and put the change in a new migration."
            ),
        }
    }
    let missing: Vec<String> = current
        .iter()
        .filter(|(version, _)| !pinned.contains_key(version))
        .map(|(version, checksum)| format!("{version:04} {checksum}"))
        .collect();
    assert!(
        missing.is_empty(),
        "new migration(s) not pinned; append to lied/tests/migration_checksums.txt:\n{}",
        missing.join("\n")
    );
}

/// #57: migration 0028 moves each voice's single instrument into
/// `voice_instrument` at position 1 (the primary), including voices that are
/// soft-deleted, and drops `voice.instrument_id`.
#[tokio::test]
async fn voice_instrument_migration_keeps_each_voices_instrument_as_its_primary() {
    let container = Postgres::default()
        .with_tag("16-alpine")
        .start()
        .await
        .expect("start postgres");
    let port = container.get_host_port_ipv4(5432).await.expect("port");
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&format!(
            "postgres://postgres:postgres@127.0.0.1:{port}/postgres"
        ))
        .await
        .expect("connect");

    let mut before = sqlx::migrate!("../migrations");
    before.migrations = before
        .migrations
        .iter()
        .filter(|m| m.version < 28)
        .cloned()
        .collect::<Vec<_>>()
        .into();
    before.run(&pool).await.expect("migrate to 27");

    let org = Uuid::now_v7();
    sqlx::query("INSERT INTO organization (id, name, slug) VALUES ($1, 'O', 'o')")
        .bind(org)
        .execute(&pool)
        .await
        .unwrap();
    let arr = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO arrangement (id, organization_id, title, slug, status) VALUES ($1, $2, 'A', 'a', 'active')",
    )
    .bind(arr)
    .bind(org)
    .execute(&pool)
    .await
    .unwrap();
    let instruments: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM instrument ORDER BY key LIMIT 2")
            .fetch_all(&pool)
            .await
            .unwrap();
    let mut voices = Vec::new();
    for (n, (instrument, removed)) in [(instruments[0], false), (instruments[1], true)]
        .into_iter()
        .enumerate()
    {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO voice (id, arrangement_id, name, slug, instrument_id, deleted_at)
             VALUES ($1, $2, $3, $3, $4, CASE WHEN $5 THEN now() END)",
        )
        .bind(id)
        .bind(arr)
        .bind(format!("v{n}"))
        .bind(instrument)
        .bind(removed)
        .execute(&pool)
        .await
        .unwrap();
        voices.push((id, instrument));
    }

    sqlx::migrate!("../migrations")
        .run(&pool)
        .await
        .expect("migrate to the end");

    for (voice, instrument) in voices {
        let rows: Vec<(Uuid, i16)> = sqlx::query_as(
            "SELECT instrument_id, position FROM voice_instrument WHERE voice_id = $1",
        )
        .bind(voice)
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(rows, vec![(instrument, 1)], "voice {voice}");
    }
    let column: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.columns
                        WHERE table_name = 'voice' AND column_name = 'instrument_id')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!column, "voice.instrument_id is dropped");
}

/// A fixed vocabulary lives twice, in the column's CHECK and in the Rust enum
/// (`text_enum!`), and a value only one of them knows is a failed read or a
/// failed write. Compare the lists (#127).
#[tokio::test]
async fn enums_match_their_check_constraints() {
    use lied::domain::{arrangement, collection, file, global_annotation, membership};

    fn values<T: std::fmt::Display>(all: &[T]) -> std::collections::BTreeSet<String> {
        all.iter().map(ToString::to_string).collect()
    }
    let db = TestDb::create_and_migrate().await;
    for (table, column, expected) in [
        ("membership", "role", values(membership::Role::ALL)),
        (
            "arrangement",
            "status",
            values(arrangement::ArrangementStatus::ALL),
        ),
        ("file", "format", values(file::FileFormat::ALL)),
        (
            "file",
            "conversion_quality",
            values(file::ConversionQuality::ALL),
        ),
        (
            "collection",
            "type",
            values(collection::CollectionType::ALL),
        ),
        (
            "global_annotation",
            "type",
            values(global_annotation::AnnotationType::ALL),
        ),
    ] {
        // The CHECKs on this column alone, as `… ARRAY['a'::text, 'b'::text] …`.
        let checks: Vec<String> = sqlx::query_scalar(
            "SELECT pg_get_constraintdef(c.oid)
             FROM pg_constraint c
             JOIN pg_attribute a ON a.attrelid = c.conrelid AND c.conkey = ARRAY[a.attnum]
             WHERE c.contype = 'c' AND c.conrelid = $1::text::regclass AND a.attname = $2",
        )
        .bind(table)
        .bind(column)
        .fetch_all(db.pool())
        .await
        .unwrap();
        let allowed: std::collections::BTreeSet<String> = checks
            .iter()
            .flat_map(|check| check.split('\'').skip(1).step_by(2))
            .map(ToString::to_string)
            .collect();
        assert_eq!(allowed, expected, "{table}.{column}: {checks:?}");
    }
}

/// #129: live tags that differ only in having no kind (or an empty one) are
/// merged into the oldest before the index that forbids them is built. No
/// arrangement loses the tag, and nothing else is touched.
#[tokio::test]
async fn kindless_duplicate_tags_are_merged_into_the_oldest() {
    let container = Postgres::default()
        .with_tag("16-alpine")
        .start()
        .await
        .expect("start postgres");
    let port = container.get_host_port_ipv4(5432).await.expect("port");
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&format!(
            "postgres://postgres:postgres@127.0.0.1:{port}/postgres"
        ))
        .await
        .expect("connect");
    let mut before = sqlx::migrate!("../migrations");
    before.migrations = before
        .migrations
        .iter()
        .filter(|m| m.version < 30)
        .cloned()
        .collect::<Vec<_>>()
        .into();
    before.run(&pool).await.expect("migrate to 29");

    let (org, other_org) = (Uuid::now_v7(), Uuid::now_v7());
    for (id, slug) in [(org, "o"), (other_org, "p")] {
        sqlx::query("INSERT INTO organization (id, name, slug) VALUES ($1, $2, $2)")
            .bind(id)
            .bind(slug)
            .execute(&pool)
            .await
            .unwrap();
    }
    let mut pieces = Vec::new();
    for slug in ["a", "b", "c"] {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO arrangement (id, organization_id, title, slug, status)
             VALUES ($1, $2, $3, $3, 'active')",
        )
        .bind(id)
        .bind(org)
        .bind(slug)
        .execute(&pool)
        .await
        .unwrap();
        pieces.push(id);
    }
    // `age` in days decides which one is the oldest, not the insert order.
    let tag = |org: Uuid, name: &'static str, kind: Option<&'static str>, age: i32, gone: bool| {
        let pool = pool.clone();
        async move {
            let id = Uuid::now_v7();
            sqlx::query(
                "INSERT INTO tag (id, organization_id, name, kind, created_at, deleted_at)
                 VALUES ($1, $2, $3, $4, now() - make_interval(days => $5),
                         CASE WHEN $6 THEN now() END)",
            )
            .bind(id)
            .bind(org)
            .bind(name)
            .bind(kind)
            .bind(age)
            .bind(gone)
            .execute(&pool)
            .await
            .unwrap();
            id
        }
    };
    let newer = tag(org, "Marsch", None, 1, false).await;
    let oldest = tag(org, "Marsch", None, 9, false).await;
    let empty_kind = tag(org, "Marsch", Some(""), 5, false).await;
    let untouched = [
        tag(org, "Marsch", Some("genre"), 9, false).await,
        tag(org, "Polka", None, 9, false).await,
        tag(other_org, "Marsch", None, 9, false).await,
    ];
    let already_deleted = tag(org, "Marsch", None, 20, true).await;

    // Piece a has both; b only the newer; c the other two duplicates.
    for (piece, tag) in [
        (pieces[0], oldest),
        (pieces[0], newer),
        (pieces[1], newer),
        (pieces[2], newer),
        (pieces[2], empty_kind),
    ] {
        sqlx::query("INSERT INTO arrangement_tag (id, arrangement_id, tag_id) VALUES ($1, $2, $3)")
            .bind(Uuid::now_v7())
            .bind(piece)
            .bind(tag)
            .execute(&pool)
            .await
            .unwrap();
    }

    sqlx::migrate!("../migrations")
        .run(&pool)
        .await
        .expect("migrate to the end");

    let live: std::collections::BTreeSet<Uuid> =
        sqlx::query_scalar("SELECT id FROM tag WHERE deleted_at IS NULL")
            .fetch_all(&pool)
            .await
            .unwrap()
            .into_iter()
            .collect();
    let mut expected: std::collections::BTreeSet<Uuid> = untouched.into_iter().collect();
    expected.insert(oldest);
    assert_eq!(live, expected);

    let mut tagged: Vec<Uuid> =
        sqlx::query_scalar("SELECT arrangement_id FROM arrangement_tag WHERE tag_id = $1")
            .bind(oldest)
            .fetch_all(&pool)
            .await
            .unwrap();
    tagged.sort();
    pieces.sort();
    assert_eq!(tagged, pieces, "every piece keeps the tag, once");

    let mut audited: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT target_id, payload->>'mergedInto' FROM audit_log
         WHERE action = 'tag.soft_delete' AND org_id = $1",
    )
    .bind(org)
    .fetch_all(&pool)
    .await
    .unwrap();
    audited.sort();
    let mut merged = vec![
        (newer, oldest.to_string()),
        (empty_kind, oldest.to_string()),
    ];
    merged.sort();
    assert_eq!(audited, merged);
    assert!(!live.contains(&already_deleted));
}
