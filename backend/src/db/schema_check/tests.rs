//! schema_check unit tests
use super::expected_indexes::get_expected_indexes;
use super::expected_schema::get_expected_schema;
use super::introspect::*;
use super::types::*;

use super::*;

#[test]
fn agent_tasks_status_check_matches_parser() {
    let sql = super::ensure_heals::agent_tasks_status_check_sql();
    for status in myriad_agent_rules::TASK_STATUS_DB_VALUES {
        assert!(
            sql.contains(&format!("'{status}'")),
            "CHECK must include {status}"
        );
    }
    assert!(sql.contains("agent_tasks_status_check"));
}

#[test]
fn media_source_check_matches_parser_and_003() {
    use crate::services::media::MediaSource;
    let heal = super::ensure_heals::media_assets_source_check_sql();
    let greenfield = include_str!("../../../migrations/media_asset_model.sql");
    for source in MediaSource::ALL {
        let quoted = format!("'{}'", source.as_str());
        assert!(heal.contains(&quoted), "heal CHECK must include {quoted}");
        assert!(
            greenfield.contains(&quoted),
            "003 CHECK must include {quoted}"
        );
        assert_eq!(MediaSource::parse(source.as_str()).unwrap(), source);
    }
    assert!(heal.contains("DROP CONSTRAINT media_assets_source_check"));
}

#[test]
fn media_kept_backfill_matches_kept_writer() {
    let prefix = super::ensure_heals::KEPT_STICKER_PRODUCER_PREFIX;
    let writer = include_str!("../../services/agent/merope/stickers/kept.rs");
    assert!(
        writer.contains(&format!("\"{prefix}{{id}}\"")),
        "kept.rs producer key changed"
    );
    assert!(writer.contains("MediaSource::Kept"));
    let sql = super::ensure_heals::media_kept_backfill_sql();
    assert!(sql.contains("source = 'channel'"));
    assert!(sql.contains(&format!("LIKE '{prefix}%'")));
}

#[test]
fn test_expected_schema_tables() {
    let tables = get_expected_schema();
    assert!(!tables.is_empty());

    // 验证关键表存在
    let table_names: Vec<&str> = tables.iter().map(|t| t.name.as_str()).collect();
    assert!(table_names.contains(&"users"));
    assert!(table_names.contains(&"configurations"));
    assert!(table_names.contains(&"platforms"));
}

/// 001/004/005 扩展表：须在 get_expected_schema / indexes 有完整条目。
#[test]
fn test_folded_extension_tables_in_expected_schema() {
    let tables = get_expected_schema();
    let names: Vec<&str> = tables.iter().map(|t| t.name.as_str()).collect();
    for required in [
        // 001 SITE ANALYTICS
        "analytics_page_daily",
        "analytics_visitor_seen",
        "analytics_event_daily",
        "analytics_event_visitor",
        "analytics_referrer_daily",
        "analytics_country_daily",
        "analytics_country_visitor",
        // 004
        "heartbeat_claims",
        "agent_memory_embeddings",
        "agent_memory_cues",
        "agent_message_embeddings",
        "agent_forgotten",
        "agent_speech_said",
        "agent_name_readings",
        "agent_nodes",
        "agent_node_events",
        "agent_topic_nodes",
        "agent_memory_topics",
        "agent_node_rows",
        "agent_node_kept",
        "agent_takeback_check",
        "agent_node_heads",
        "agent_node_placements",
        "agent_node_inbox",
        "agent_node_instructions",
        "agent_node_migrations",
        "agent_sync_devices",
        "agent_her_copy",
        "agent_her_moves",
        "agent_host_import",
        "agent_host_import_staging",
        "agent_host_backups",
        "agent_kept_for_her",
        "agent_log_accounts",
        "agent_log_partners",
        "agent_log_rows",
        "agent_log_payloads",
        "agent_log_audience_keys",
        "agent_log_object_keys",
        "agent_log_ledgers",
        "agent_log_elsewhere",
        "agent_log_counters",
        "agent_log_clock",
        "agent_log_full_links",
        "agent_lease_grants",
        "agent_lease_ends",
        "agent_lease_deputies",
        "agent_affect_events",
        "agent_affect_anchor",
        "agent_persona_field_history",
        "agent_intentions",
        "agent_autonomy_grants",
        "rig_jobs",
        "rig_job_steps",
        "rig_job_keys",
        "rig_job_calls",
        "rig_api_tenants",
        "rig_api_keys",
        "rig_api_job_usage",
        "rig_api_request_windows",
        "figure_studio_keys",
        // 005 扩展
        "federation_content_filters",
        "federation_policy_settings",
        "federation_domain_aliases",
        "federation_object_interactions",
        // 005
        "federation_inbox_receipts",
        // 003
        "phantasi_note_docs",
        "phantasi_note_authors",
        "phantasi_source_applications",
        "media_assets",
        "media_references",
        // 006
        "user_identities",
    ] {
        assert!(
            names.contains(&required),
            "missing table in get_expected_schema: {required}"
        );
    }

    let page = tables
        .iter()
        .find(|t| t.name == "analytics_page_daily")
        .expect("analytics_page_daily");
    for col in [
        "day",
        "path",
        "views",
        "unique_visitors",
        "engagement_ms",
        "engaged_views",
    ] {
        assert!(
            page.columns.iter().any(|c| c.name == col),
            "analytics_page_daily missing column {col}"
        );
    }

    let policy = tables
        .iter()
        .find(|t| t.name == "federation_policy_settings")
        .expect("federation_policy_settings");
    for col in [
        "min_trust_level",
        "allowed_domains",
        "auto_discover",
        "rate_max_requests",
        "rate_window_seconds",
        "rate_trusted_multiplier",
    ] {
        assert!(
            policy.columns.iter().any(|c| c.name == col),
            "federation_policy_settings missing column {col}"
        );
    }

    let instances = tables
        .iter()
        .find(|t| t.name == "federation_instances")
        .expect("federation_instances");
    assert!(
        instances.columns.iter().any(|c| c.name == "failing_since"),
        "federation_instances.failing_since must be in expected schema (005 + generic ADD)"
    );
    let delivery = tables
        .iter()
        .find(|t| t.name == "federation_delivery_queue")
        .expect("federation_delivery_queue");
    for col in ["lease_token", "lease_expires_at"] {
        assert!(
            delivery.columns.iter().any(|c| c.name == col),
            "federation_delivery_queue missing column {col}"
        );
    }

    let indexes = get_expected_indexes();
    let idx_names: Vec<&str> = indexes.iter().map(|i| i.name.as_str()).collect();
    for required in [
        "idx_analytics_page_daily_day",
        "idx_analytics_country_daily_day",
        "idx_heartbeat_claims_claimed_at",
        "idx_agent_intentions_user_status",
        "idx_agent_intentions_user_updated",
        "idx_agent_intentions_source_event",
        "idx_agent_intentions_user_source_event",
        "idx_federation_domain_aliases_new",
        "idx_fed_interactions_object_kind",
        "idx_fed_interactions_user_kind_created",
        "federation_inbox_receipts_pkey",
        "idx_delivery_lease_expiry",
        "idx_delivery_queue_target_domain",
        "idx_user_identities_provider_uid",
        "idx_user_identities_user",
        "idx_user_identities_provider_email",
        "idx_platform_metadata_user_platform",
        "idx_media_assets_public_id",
        "idx_media_references_slot",
    ] {
        assert!(
            idx_names.contains(&required),
            "missing index in get_expected_indexes: {required}"
        );
    }
}

#[test]
fn partial_unique_indexes_stay_out_of_generic_ddl() {
    let indexes = get_expected_indexes();
    let names: Vec<&str> = indexes.iter().map(|idx| idx.name.as_str()).collect();
    for partial in [
        "idx_phantasi_sources_note_type",
        "idx_rsshub_instances_global_url",
        "idx_phantasi_source_applications_pending_site",
        "idx_tapp_shortcuts_owner_chord",
        "idx_media_assets_producer_key",
        "idx_phantasi_items_source_slug",
    ] {
        assert!(
            !names.contains(&partial),
            "{partial} is partial unique and must not go through generic index DDL"
        );
    }
}

#[test]
fn media_asset_model_is_in_expected_schema_and_003() {
    let migration = include_str!("../../../migrations/003_phantasi_system.rs");
    let sql = include_str!("../../../migrations/media_asset_model.sql");
    assert!(migration.contains("media_asset_model.sql"));
    assert!(sql.contains("idx_media_assets_producer_key"));
    assert!(sql.contains("NULLS NOT DISTINCT"));
    assert!(sql.contains("ON DELETE RESTRICT"));
    assert!(sql.contains("ON DELETE SET NULL"));
    assert!(!sql.contains("ON DELETE CASCADE"));

    let tables = get_expected_schema();
    let assets = tables
        .iter()
        .find(|t| t.name == "media_assets")
        .expect("media_assets");
    for col in [
        "public_id",
        "scope",
        "owner_user_id",
        "storage_key",
        "state",
        "exposure",
        "source",
        "checksum_sha256",
        "write_token",
        "write_lease_until",
        "producer_key",
        "references_complete",
    ] {
        assert!(
            assets.columns.iter().any(|c| c.name == col),
            "media_assets missing column {col}"
        );
    }
}

#[test]
fn test_users_schema_includes_tapp_install_disabled() {
    let tables = get_expected_schema();
    let users = tables
        .iter()
        .find(|t| t.name == "users")
        .expect("users table");
    assert!(
        users
            .columns
            .iter()
            .any(|c| c.name == "tapp_install_disabled"),
        "users must define tapp_install_disabled"
    );
}

#[test]
fn test_users_schema_includes_is_owner() {
    let tables = get_expected_schema();
    let users = tables
        .iter()
        .find(|t| t.name == "users")
        .expect("users table");
    assert!(
        users.columns.iter().any(|c| c.name == "is_owner"),
        "users must define is_owner (schema_check / base 001)"
    );
}

#[test]
fn test_users_schema_includes_token_version() {
    let tables = get_expected_schema();
    let users = tables
        .iter()
        .find(|t| t.name == "users")
        .expect("users table");
    let col = users
        .columns
        .iter()
        .find(|c| c.name == "token_version")
        .expect("users must define token_version (MYR-005 session epoch)");
    assert_eq!(col.default_value.as_deref(), Some("0"));
}

#[test]
fn test_users_schema_includes_locale() {
    let tables = get_expected_schema();
    let users = tables
        .iter()
        .find(|t| t.name == "users")
        .expect("users table");
    let col = users
        .columns
        .iter()
        .find(|c| c.name == "locale")
        .expect("users must define locale (account UI language)");
    assert_eq!(col.data_type, "character varying");
}

#[test]
fn test_agent_addressee_schema_includes_music_mood_cooldown() {
    let tables = get_expected_schema();
    let addressee = tables
        .iter()
        .find(|table| table.name == "agent_addressee_state")
        .expect("agent_addressee_state table");
    let column = addressee
        .columns
        .iter()
        .find(|column| column.name == "music_mood_credited_at")
        .expect("music mood cooldown must be durable and field-healed");
    assert_eq!(column.data_type, "timestamp with time zone");
}

#[test]
fn test_default_platform_seeds_include_x_and_core() {
    let seeds = default_platform_seeds();
    let names: Vec<&str> = seeds.iter().map(|s| s.name).collect();
    for required in crate::services::platform_id::PlatformId::ALL {
        assert!(
            names
                .iter()
                .any(|name| crate::services::platform_id::PlatformId::parse(name)
                    == Some(required)),
            "missing default platform seed: {}",
            required
        );
    }
    // name 唯一
    let mut sorted = names.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), names.len());
}

#[test]
fn test_default_config_seeds_include_quota_and_explicit_open_permissions() {
    let seeds = default_config_seeds();
    let values: std::collections::HashMap<_, _> = seeds.into_iter().collect();
    assert_eq!(values["user_ai_daily_calls"], serde_json::json!(50));
    assert_eq!(values["guest_ai_daily_tokens"], serde_json::json!(5000));
    assert_eq!(values["user_perm_storage_write"], serde_json::json!(false));
    assert_eq!(values["guest_perm_storage_write"], serde_json::json!(false));
    // federation 拆分后三个 Elevated 写域进入可配置下放集合，默认关闭
    assert_eq!(
        values["user_perm_federation_post"],
        serde_json::json!(false)
    );
    assert_eq!(
        values["user_perm_federation_channel"],
        serde_json::json!(false)
    );
    assert_eq!(
        values["user_perm_federation_room"],
        serde_json::json!(false)
    );
    assert!(!values.contains_key("guest_perm_federation_post"));
    assert!(!values.contains_key("guest_perm_federation_channel"));
    assert!(!values.contains_key("guest_perm_federation_room"));
    assert_eq!(
        values["user_perm_phantasi_comment_write"],
        serde_json::json!(false)
    );
    assert!(!values.contains_key("guest_perm_phantasi_comment_write"));
    assert!(!values.contains_key("user_perm_component_theme"));
    assert!(!values.contains_key("user_perm_shortcut_register"));
    assert_eq!(values["stash_hidden_capacity"], serde_json::json!(8));
    assert_eq!(values["stash_hidden_idle_seconds"], serde_json::json!(300));
    assert_eq!(values["resident_quota_per_app"], serde_json::json!(1));
    assert_eq!(values["resident_quota_site_total"], serde_json::json!(3));
}

#[tokio::test]
async fn runtime_config_seed_preserves_existing_values_and_is_idempotent() {
    let Some(url) = crate::db::test_url(&["MYRIAD_CONFIG_SEED_DB"]) else {
        eprintln!("skipping: set MYRIAD_CONFIG_SEED_DB to run the runtime config seed test");
        return;
    };

    use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
    // A schema of its own in the test database: nothing is written to
    // `public` there.
    let schema = crate::db::IsolatedSchema::migrated(&url, "config_seed").await;
    let db = schema.db.clone();
    db.execute_unprepared(
        r#"
        CREATE TABLE IF NOT EXISTS configurations (
            id SERIAL PRIMARY KEY,
            key VARCHAR(255) NOT NULL UNIQUE,
            value JSONB NOT NULL,
            updated_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        TRUNCATE configurations;
        INSERT INTO configurations (key, value) VALUES
            ('user_perm_component_theme', 'false'::jsonb),
            ('user_ai_daily_calls', '999'::jsonb);
        "#,
    )
    .await
    .expect("prepare config seed database");

    let inserted = ensure_default_config(&db)
        .await
        .expect("seed missing runtime config rows");
    assert!(inserted > 0);

    let rows = db
        .query_all_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT key, value FROM configurations".to_string(),
        ))
        .await
        .expect("read seeded config rows");
    let values: std::collections::HashMap<String, serde_json::Value> = rows
        .into_iter()
        .map(|row| {
            (
                row.try_get::<String>("", "key").expect("config key"),
                row.try_get::<serde_json::Value>("", "value")
                    .expect("config value"),
            )
        })
        .collect();
    assert_eq!(
        values["user_perm_component_theme"],
        serde_json::json!(false)
    );
    assert_eq!(values["user_ai_daily_calls"], serde_json::json!(999));
    assert_eq!(
        values["user_perm_shortcut_register"],
        serde_json::json!(true)
    );
    assert_eq!(values["stash_hidden_capacity"], serde_json::json!(8));
    assert_eq!(values["resident_quota_site_total"], serde_json::json!(3));

    let second = ensure_default_config(&db)
        .await
        .expect("repeat config seed");
    assert_eq!(second, 0, "runtime config seed must be idempotent");
    schema.drop().await;
}

#[test]
fn test_tapps_schema_includes_approved_permissions() {
    let tables = get_expected_schema();
    let tapps = tables
        .iter()
        .find(|t| t.name == "tapps")
        .expect("tapps table");
    let col = tapps
        .columns
        .iter()
        .find(|c| c.name == "approved_permissions")
        .expect("tapps.approved_permissions must be in expected schema (002 + generic ADD)");
    assert_eq!(col.data_type, "jsonb");
    assert_eq!(col.default_value.as_deref(), Some("'[]'"));
}

#[test]
fn test_tapps_schema_includes_needs_reauthorization_marker() {
    // Durable re-authorization marker, default false.
    let tables = get_expected_schema();
    let tapps = tables
        .iter()
        .find(|t| t.name == "tapps")
        .expect("tapps table");
    let col = tapps
        .columns
        .iter()
        .find(|c| c.name == "needs_reauthorization")
        .expect("tapps.needs_reauthorization must be in expected schema (002 + 016 + generic ADD)");
    assert_eq!(col.data_type, "boolean");
    assert_eq!(col.default_value.as_deref(), Some("false"));
}

#[test]
fn test_tapp_storage_schema_includes_credential_fields() {
    let tables = get_expected_schema();
    let storage = tables
        .iter()
        .find(|table| table.name == "tapp_storage")
        .expect("tapp_storage table");
    for (name, data_type) in [
        ("encrypted_value", "text"),
        ("binding_fingerprint", "character varying"),
    ] {
        let column = storage
            .columns
            .iter()
            .find(|column| column.name == name)
            .unwrap_or_else(|| panic!("tapp_storage.{name} must be field-healed"));
        assert_eq!(column.data_type, data_type);
    }
}

#[test]
fn test_generate_add_column_ddl() {
    let col = ColumnDef {
        name: "test_col".into(),
        data_type: "VARCHAR(255)".into(),
        default_value: Some("'default'".into()),
        not_null: false,
    };

    let ddl = generate_add_column_ddl("users", &col);
    assert!(ddl.contains("ALTER TABLE users"));
    assert!(ddl.contains("ADD COLUMN IF NOT EXISTS"));
    assert!(ddl.contains("test_col"));
    assert!(ddl.contains("DEFAULT 'default'"));
    assert!(!ddl.contains("NOT NULL"));
}

#[test]
fn test_generate_add_column_ddl_preserves_not_null() {
    let col = ColumnDef::new("username", "character varying").not_null();
    let ddl = generate_add_column_ddl("users", &col);
    assert!(
        ddl.contains("username character varying NOT NULL"),
        "repair ADD COLUMN must keep greenfield NOT NULL: {ddl}"
    );
    assert!(!ddl.contains("DEFAULT"));
}

#[test]
fn test_users_username_is_not_null_in_expected_schema() {
    let tables = get_expected_schema();
    let users = tables
        .iter()
        .find(|t| t.name == "users")
        .expect("users table");
    let username = users
        .columns
        .iter()
        .find(|c| c.name == "username")
        .expect("users.username");
    assert!(
        username.not_null,
        "greenfield users.username is NOT NULL; expected schema must record it"
    );
}

#[test]
fn test_generate_create_index_ddl() {
    let idx = IndexDef {
        name: "idx_test".into(),
        table: "users".into(),
        columns: vec!["col1".into(), "col2".into()],
        is_unique: true,
    };

    let ddl = generate_create_index_ddl(&idx);
    assert!(ddl.contains("CREATE UNIQUE INDEX IF NOT EXISTS"));
    assert!(ddl.contains("idx_test"));
    assert!(ddl.contains("col1, col2"));
}

#[test]
fn platform_metadata_requires_user_platform_unique() {
    let idx = get_expected_indexes()
        .into_iter()
        .find(|item| item.name == "idx_platform_metadata_user_platform")
        .expect("idx_platform_metadata_user_platform");
    assert!(idx.is_unique);
    assert_eq!(idx.table, "platform_metadata");
    assert_eq!(idx.columns, vec!["user_id", "platform_name"]);
}

/// **CI 漂移闸门。**
///
/// 在一个刚跑完 `Migrator::up` 的全新数据库上，`report_schema_drift` 必须返回空。
/// 一旦不为空，就说明 `migrations/` 里的建表语句与 `get_expected_schema()` 已经不一致。
///
/// 需要真实 PostgreSQL。没有 `MYRIAD_SCHEMA_DRIFT_DB` 时静默跳过，
/// 这样本地 `cargo test` 不受影响；CI 里由 postgres service 提供该变量。
#[tokio::test]
async fn migrations_leave_no_schema_drift() {
    let Some(url) = crate::db::test_url(&["MYRIAD_SCHEMA_DRIFT_DB"]) else {
        eprintln!("skipping: set MYRIAD_SCHEMA_DRIFT_DB to run the schema drift gate");
        return;
    };

    // Both of these migrate `public` itself: two at once make the same types
    // there and one fails. Every turn, so neither runs beside the other.
    let _turn = crate::db::SCHEMA_WORK
        .acquire_many(2)
        .await
        .expect("never closed");
    let db = sea_orm::Database::connect(&url)
        .await
        .expect("connect to the drift-check database");

    crate::db::Migrator::up(&db, None)
        .await
        .expect("migrations must apply cleanly to an empty database");

    let drift = report_schema_drift(&db)
        .await
        .expect("drift report must succeed");

    assert!(
        drift.is_empty(),
        "migrations and the schema_check expectation list disagree on {} item(s).\n\
         Either the migration is missing this structure, or schema_check declares \n\
         something the migrations never create:\n{}",
        drift.len(),
        drift.summary()
    );

    use sea_orm::{ConnectionTrait, DatabaseBackend, Statement, TransactionTrait};
    // Fixture account (user-owned tables reject unknown positive user ids).
    db.execute_unprepared("INSERT INTO users (id, username) VALUES (2147483647, 'schema-fixture')")
        .await
        .expect("insert fixture user");
    let invalid = db
        .execute_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            r#"
INSERT INTO tapp_storage
    (user_id, tapp_id, key, value, encrypted_value, created_at, updated_at)
VALUES
    (2147483647, 'schema.constraint.test', 'ordinary', '{}'::jsonb, 'ciphertext', NOW(), NOW())
"#
            .to_string(),
        ))
        .await;
    assert!(
        invalid.is_err(),
        "tapp_storage must reject encrypted payloads outside _credentials.*"
    );

    // The generic path puts back a missing index, in its declared shape, and
    // a database that ran 004 before her copy gets it, its old one-row host
    // lease taken apart into her copy and her lease. Its devices still carry
    // the retired parent/child flag and its one-parent index, which go.
    // A persona row from before her zone gets the column, empty (the site's).
    db.execute_unprepared(
        r#"
DROP INDEX idx_phantasi_items_source_recent;
DROP INDEX idx_metadata_history_user_date;
DROP TABLE agent_her_moves;
DROP TABLE agent_her_copy;
DROP FUNCTION agent_her_copy_guard(), agent_her_place_changed();
CREATE TABLE agent_host_lease (
    id VARCHAR(8) PRIMARY KEY CHECK (id = 'her'),
    holder VARCHAR(40) NOT NULL,
    lineage VARCHAR(36) NOT NULL,
    epoch BIGINT NOT NULL CHECK (epoch >= 1),
    state VARCHAR(12) NOT NULL,
    move JSONB,
    updated_at TIMESTAMPTZ NOT NULL,
    done JSONB
);
INSERT INTO agent_host_lease (id, holder, lineage, epoch, state, updated_at, done)
VALUES ('her', 'dev_schema_fixture', 'lineage-fixture', 4, 'live', NOW(),
        '{"id": "mv_1", "kind": "move", "epoch": 4}');
DROP TABLE agent_lease_grants;
DROP FUNCTION agent_lease_grants_guard();
DROP TABLE agent_log_payloads;
DROP TABLE agent_log_rows;
ALTER TABLE agent_sync_devices ADD COLUMN role VARCHAR(8) NOT NULL DEFAULT 'child'
    CHECK (role IN ('parent', 'child'));
CREATE UNIQUE INDEX idx_agent_sync_devices_one_parent
    ON agent_sync_devices (user_id) WHERE role = 'parent' AND revoked_at IS NULL;
INSERT INTO agent_sync_devices (id, user_id, name, role, token_hash, token_hint, created_at)
VALUES ('dev_schema_fixture', 2147483647, 'old Mac', 'parent', 'h', 'mys_fixture', NOW());
DROP TABLE agent_affect_anchor;
DROP TABLE agent_affect_events;
DROP TABLE agent_persona_field_history;
DROP TABLE agent_node_kept;
DROP TABLE agent_takeback_check;
DROP TABLE rig_job_calls;
DROP TABLE rig_job_keys;
DROP TABLE rig_job_steps;
DROP TABLE rig_jobs;
DROP TABLE rig_api_request_windows;
DROP TABLE rig_api_job_usage;
DROP TABLE rig_api_keys;
DROP TABLE rig_api_tenants;
DROP TABLE figure_studio_keys;
INSERT INTO agent_persona (id, name, updated_at) VALUES ('site', 'Merope', NOW());
ALTER TABLE agent_persona DROP COLUMN zone, DROP COLUMN field_revs;
INSERT INTO agent_memories (id, kind, content, source, venue, valid_from, created_at, updated_at)
VALUES ('own_schema_fixture', 'doing', '去河边走了一圈', 'own', 'own', NOW(), NOW(), NOW());
ALTER TABLE agent_memories DROP COLUMN superseded_by, DROP COLUMN origin, DROP COLUMN happened,
    DROP COLUMN refs, DROP COLUMN written_by, DROP COLUMN words_at;
INSERT INTO agent_proactive_messages (user_id, role, content, created_at)
VALUES (2147483647, 'assistant', '在忙吗？', NOW());
DROP TRIGGER trg_agent_proactive_messages_conversation_updated ON agent_proactive_messages;
ALTER TABLE agent_proactive_messages DROP COLUMN say_id, DROP COLUMN metadata;
"#,
    )
    .await
    .unwrap();
    ensure_schema(&db)
        .await
        .expect("schema heal must put back missing indexes");
    // A database from before what was seen to still hold gets its table back.
    let kept = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT to_regclass('agent_node_kept') IS NOT NULL AS there",
        ))
        .await
        .unwrap()
        .unwrap();
    assert!(kept.try_get::<bool>("", "there").unwrap());
    // A database from before rig generation jobs gets both tables.
    let jobs = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT to_regclass('rig_jobs') IS NOT NULL \
             AND to_regclass('rig_job_steps') IS NOT NULL \
             AND to_regclass('rig_job_keys') IS NOT NULL \
             AND to_regclass('rig_job_calls') IS NOT NULL \
             AND to_regclass('idx_rig_jobs_active_heartbeat') IS NOT NULL AS there",
        ))
        .await
        .unwrap()
        .unwrap();
    assert!(jobs.try_get::<bool>("", "there").unwrap());
    // A database from before the rig API gets its tenants, keys and counters.
    let rig_api = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT to_regclass('rig_api_tenants') IS NOT NULL \
             AND to_regclass('rig_api_keys') IS NOT NULL \
             AND to_regclass('rig_api_job_usage') IS NOT NULL \
             AND to_regclass('idx_rig_api_keys_created_by') IS NOT NULL \
             AND to_regclass('idx_rig_jobs_active_caller') IS NOT NULL \
             AND to_regclass('rig_api_request_windows') IS NOT NULL \
             AND to_regclass('idx_rig_api_keys_prefix') IS NOT NULL AS there",
        ))
        .await
        .unwrap()
        .unwrap();
    assert!(rig_api.try_get::<bool>("", "there").unwrap());
    // A database from before Figure Studio could connect gets its keys.
    let studio = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT to_regclass('figure_studio_keys') IS NOT NULL AS there",
        ))
        .await
        .unwrap()
        .unwrap();
    assert!(studio.try_get::<bool>("", "there").unwrap());
    // On a database that ran 004 and was healed, the file runs again as it is.
    db.execute_unprepared(include_str!("../../../migrations/memory_nodes.sql"))
        .await
        .expect("memory_nodes.sql runs again on a migrated database");
    let index = db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres,
        "SELECT indexdef FROM pg_indexes WHERE schemaname = current_schema() AND indexname = 'idx_phantasi_items_source_recent'"))
        .await.unwrap().unwrap();
    assert!(
        index
            .try_get::<String>("", "indexdef")
            .unwrap()
            .contains("published_at DESC NULLS LAST, id DESC")
    );
    // The retired flag is gone, the device kept.
    let retired = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT \
             (SELECT COUNT(*) FROM pg_indexes WHERE schemaname = current_schema() \
              AND indexname = 'idx_agent_sync_devices_one_parent')::BIGINT AS indexes, \
             (SELECT COUNT(*) FROM information_schema.columns WHERE table_schema = current_schema() \
              AND table_name = 'agent_sync_devices' AND column_name = 'role')::BIGINT AS columns, \
             (SELECT COUNT(*) FROM agent_sync_devices WHERE id = 'dev_schema_fixture')::BIGINT AS kept",
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            retired.try_get::<i64>("", "indexes").unwrap(),
            retired.try_get::<i64>("", "columns").unwrap(),
            retired.try_get::<i64>("", "kept").unwrap(),
        ),
        (0, 0, 1),
        "the one-parent index and the role column go, the device stays"
    );
    // The old lease was taken apart: she lives on the device, at its epoch,
    // and the commit it kept is still answered. The old table is gone.
    let taken = crate::services::persona_sync::lease::read(&db)
        .await
        .unwrap()
        .expect("her copy is made from the old lease");
    assert_eq!(
        (
            taken.place(),
            taken.epoch,
            taken.lineage.as_str(),
            taken.done.map(|done| (done.id, done.epoch))
        ),
        (
            crate::services::persona_sync::lease::Where::Elsewhere("dev_schema_fixture".into()),
            4,
            "lineage-fixture",
            Some(("mv_1".to_string(), 4))
        )
    );
    assert!(
        db.query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT to_regclass('agent_host_lease')::text AS name",
        ))
        .await
        .unwrap()
        .and_then(|row| row.try_get::<Option<String>>("", "name").ok().flatten())
        .is_none(),
        "the old lease is gone"
    );
    // Her copy keeps its lineage, and is one.
    assert!(
        db.execute_unprepared("UPDATE agent_her_copy SET lineage = 'another'")
            .await
            .is_err(),
        "the lineage does not change in place"
    );
    assert!(
        db.execute_unprepared(
            "INSERT INTO agent_her_copy (id, lineage, state, state_at) \
             VALUES ('second', 'x', 'live', NOW())"
        )
        .await
        .is_err(),
        "one copy"
    );
    assert!(
        db.execute_unprepared(
            "INSERT INTO agent_her_moves (id, kind, from_holder, to_holder, phase, started_by, \
             started_at, updated_at) VALUES \
             ('mv_a', 'move', 'site', 'd', 'proposed', 'owner', NOW(), NOW()), \
             ('mv_b', 'move', 'site', 'd', 'proposed', 'owner', NOW(), NOW())"
        )
        .await
        .is_err(),
        "one move under way"
    );
    db.execute_unprepared(
        "DELETE FROM agent_her_moves; DELETE FROM agent_her_copy; TRUNCATE agent_lease_grants",
    )
    .await
    .unwrap();
    // Her log on the server is back too; a grant is only ever added.
    db.execute_unprepared(
        "INSERT INTO agent_lease_grants (epoch, holder, issued, how, created_at, move_id) \
         VALUES (1, 'site', 'r1', 'first', NOW(), NULL), (2, 'dev_mac', 'r2', 'handover', NOW(), NULL), \
         (3, NULL, 'r3', 'freeze', NOW(), 'mv_1')",
    )
    .await
    .expect("the heal creates the lease grants, a freeze held by no one");
    assert!(
        db.execute_unprepared(
            "INSERT INTO agent_lease_grants (epoch, holder, issued, how, created_at) \
             VALUES (4, NULL, 'r4', 'thaw', NOW())"
        )
        .await
        .is_err(),
        "only a freeze is held by no one"
    );
    for refused in [
        "UPDATE agent_lease_grants SET holder = 'dev_win' WHERE epoch = 2",
        "DELETE FROM agent_lease_grants WHERE epoch = 2",
    ] {
        assert!(db.execute_unprepared(refused).await.is_err(), "{refused}");
    }
    db.execute_unprepared(
        "TRUNCATE agent_lease_grants; SELECT COUNT(*) FROM agent_log_rows; \
         SELECT COUNT(*) FROM agent_log_payloads",
    )
    .await
    .expect("the heal creates her log's rows and payloads");
    db.execute_unprepared("DELETE FROM agent_sync_devices WHERE id = 'dev_schema_fixture'")
        .await
        .expect("remove fixture device");
    for table in [
        "agent_affect_events",
        "agent_affect_anchor",
        "agent_persona_field_history",
    ] {
        assert!(
            db.query_one_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                format!("SELECT to_regclass('{table}')::text AS name"),
            ))
            .await
            .unwrap()
            .and_then(|row| row.try_get::<Option<String>>("", "name").ok().flatten())
            .is_some(),
            "the heal creates {table}"
        );
    }
    let zone = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT zone, field_revs FROM agent_persona WHERE id = 'site'",
        ))
        .await
        .unwrap()
        .expect("the persona row is kept");
    assert_eq!(zone.try_get::<String>("", "zone").unwrap(), "");
    assert_eq!(
        zone.try_get::<serde_json::Value>("", "field_revs").unwrap(),
        serde_json::json!({})
    );
    let memory = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT origin, superseded_by, happened, refs, written_by, words_at FROM agent_memories \
             WHERE id = 'own_schema_fixture'",
        ))
        .await
        .unwrap()
        .expect("the memory row is kept");
    assert_eq!(memory.try_get::<String>("", "origin").unwrap(), "site");
    assert_eq!(
        memory
            .try_get::<Option<String>>("", "superseded_by")
            .unwrap(),
        None
    );
    // Its provenance comes back empty: nothing is filled in for an old row.
    for column in ["happened", "refs"] {
        assert_eq!(
            memory
                .try_get::<Option<serde_json::Value>>("", column)
                .unwrap(),
            None,
            "{column}"
        );
    }
    assert_eq!(
        memory.try_get::<Option<String>>("", "written_by").unwrap(),
        None
    );
    assert_eq!(
        memory
            .try_get::<Option<chrono::DateTime<chrono::FixedOffset>>>("", "words_at")
            .unwrap(),
        None
    );
    // A line she said before lines kept their `say`: the columns come back, empty.
    let line = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT say_id, metadata FROM agent_proactive_messages WHERE user_id = 2147483647",
        ))
        .await
        .unwrap()
        .expect("the line is kept");
    assert_eq!(line.try_get::<Option<String>>("", "say_id").unwrap(), None);
    assert_eq!(
        line.try_get::<Option<serde_json::Value>>("", "metadata")
            .unwrap(),
        None
    );
    ensure_schema(&db)
        .await
        .expect("a second startup changes nothing");
    db.execute_unprepared("DELETE FROM agent_proactive_messages WHERE user_id = 2147483647")
        .await
        .expect("remove fixture line");
    db.execute_unprepared("DELETE FROM agent_memories WHERE id = 'own_schema_fixture'")
        .await
        .expect("remove fixture memory");
    db.execute_unprepared("DELETE FROM agent_persona WHERE id = 'site'")
        .await
        .expect("remove fixture persona");
    db.execute_unprepared("DELETE FROM users WHERE id = 2147483647")
        .await
        .expect("remove fixture user");
    let healed_drift = report_schema_drift(&db)
        .await
        .expect("drift report after heal must succeed");
    assert!(
        healed_drift.is_empty(),
        "the heal must restore the authoritative schema:\n{}",
        healed_drift.summary()
    );

    // `ROLLBACK TO SAVEPOINT` must drop post-savepoint writes in this txn.
    let txn = db.begin().await.expect("begin receipt savepoint probe");
    txn.execute_unprepared(
        "CREATE TEMP TABLE receipt_savepoint_probe (value INTEGER) ON COMMIT DROP",
    )
    .await
    .expect("create receipt savepoint probe table");
    crate::federation::inbox::begin_receipt_handler_effects(&txn)
        .await
        .expect("create handler savepoint");
    txn.execute_unprepared("INSERT INTO receipt_savepoint_probe (value) VALUES (1)")
        .await
        .expect("write simulated handler side effect");
    crate::federation::inbox::rollback_receipt_handler_effects(&txn)
        .await
        .expect("rollback simulated rejected-handler effects");
    let remaining = txn
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT COUNT(*)::BIGINT AS count FROM receipt_savepoint_probe".to_string(),
        ))
        .await
        .expect("query receipt savepoint probe")
        .expect("receipt savepoint count row");
    assert_eq!(
        remaining
            .try_get::<i64>("", "count")
            .expect("read receipt savepoint count"),
        0,
        "permanent rejection must not commit handler writes"
    );
    txn.rollback()
        .await
        .expect("rollback receipt savepoint probe");
}

/// Real PostgreSQL regression coverage for the room outbox commit boundary and
/// per-delivery lease ownership. The CI schema-drift service supplies the DB;
/// temp tables shadow production names and the outer transaction rolls back.
#[tokio::test]
async fn federation_outbox_and_delivery_lease_db_contracts() {
    let Some(url) = crate::db::test_url(&["MYRIAD_SCHEMA_DRIFT_DB"]) else {
        eprintln!("skipping: set MYRIAD_SCHEMA_DRIFT_DB to run federation DB contracts");
        return;
    };

    use sea_orm::{ConnectionTrait, Database, DatabaseBackend, Statement, TransactionTrait};
    use uuid::Uuid;

    let db = Database::connect(&url)
        .await
        .expect("connect to federation contract database");
    let outer = db
        .begin()
        .await
        .expect("begin federation contract transaction");
    outer
        .execute_unprepared(
            r#"
CREATE TEMP TABLE federation_activities (
    id SERIAL PRIMARY KEY,
    activity_id TEXT NOT NULL UNIQUE,
    user_id INTEGER,
    activity_type VARCHAR(64) NOT NULL,
    object_type VARCHAR(64),
    object_json JSON NOT NULL,
    is_local BOOLEAN NOT NULL DEFAULT TRUE,
    published_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
) ON COMMIT DROP;
CREATE TEMP TABLE users (
    id INTEGER PRIMARY KEY,
    username TEXT NOT NULL
) ON COMMIT DROP;
CREATE TEMP TABLE federation_room_messages (
    message_id TEXT PRIMARY KEY,
    room_id TEXT
) ON COMMIT DROP;
CREATE TEMP TABLE federation_rooms (
    room_id TEXT PRIMARY KEY,
    owner_actor TEXT NOT NULL,
    home_server TEXT NOT NULL
) ON COMMIT DROP;
CREATE TEMP TABLE federation_room_members (
    room_id TEXT NOT NULL,
    actor_url TEXT NOT NULL,
    is_local BOOLEAN NOT NULL,
    membership_status TEXT
) ON COMMIT DROP;
CREATE TEMP TABLE federation_remote_actors (
    id SERIAL PRIMARY KEY,
    actor_url TEXT NOT NULL UNIQUE,
    inbox_url TEXT NOT NULL,
    domain TEXT NOT NULL
) ON COMMIT DROP;
CREATE TEMP TABLE federation_instances (
    domain TEXT PRIMARY KEY,
    failure_count INTEGER NOT NULL DEFAULT 0,
    failing_since TIMESTAMPTZ,
    last_success_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
) ON COMMIT DROP;
CREATE TEMP TABLE federation_follows (
    id SERIAL PRIMARY KEY,
    user_id INTEGER NOT NULL,
    remote_actor_id INTEGER NOT NULL,
    direction TEXT NOT NULL,
    status TEXT NOT NULL,
    accepted_at TIMESTAMPTZ
) ON COMMIT DROP;
CREATE TEMP TABLE federation_channels (
    id SERIAL PRIMARY KEY,
    channel_id TEXT NOT NULL UNIQUE,
    remote_actor_id INTEGER NOT NULL,
    status TEXT NOT NULL,
    closed_at TIMESTAMPTZ
) ON COMMIT DROP;
CREATE TEMP TABLE federation_channel_messages (
    channel_id TEXT NOT NULL,
    message_id TEXT PRIMARY KEY,
    payload JSON NOT NULL
) ON COMMIT DROP;
CREATE TEMP TABLE federation_file_transfers (
    channel_id TEXT NOT NULL,
    room_id TEXT,
    transfer_id TEXT PRIMARY KEY,
    status TEXT NOT NULL
) ON COMMIT DROP;
CREATE TEMP TABLE federation_delivery_queue (
    id SERIAL PRIMARY KEY,
    activity_id INTEGER NOT NULL,
    target_inbox TEXT NOT NULL,
    target_domain TEXT NOT NULL CHECK (target_domain <> 'reject.example'),
    status VARCHAR(20) NOT NULL DEFAULT 'pending',
    attempts INTEGER NOT NULL DEFAULT 0,
    max_attempts INTEGER NOT NULL DEFAULT 12,
    last_attempt_at TIMESTAMPTZ,
    lease_token UUID,
    lease_expires_at TIMESTAMPTZ,
    next_retry_at TIMESTAMPTZ DEFAULT NOW(),
    error_message TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (activity_id, target_inbox)
) ON COMMIT DROP;
INSERT INTO federation_room_members
    (room_id, actor_url, is_local, membership_status)
VALUES ('room-contract', 'https://peer.example/users/bob', FALSE, 'active');
INSERT INTO federation_remote_actors (actor_url, inbox_url, domain)
VALUES ('https://peer.example/users/bob', 'https://peer.example/inbox', 'reject.example');
"#,
        )
        .await
        .expect("create isolated federation contract tables");

    let failed = outer.begin().await.expect("begin failed outbox savepoint");
    failed
        .execute_unprepared(
            "INSERT INTO federation_room_messages (message_id) VALUES ('message-failed')",
        )
        .await
        .expect("stage local room message");
    let fanout_error = crate::federation::room::fanout_to_remote_members(
        &failed,
        i32::MAX,
        "room-contract",
        "https://local.example/activities/failed",
        &serde_json::json!({"id": "https://local.example/activities/failed"}),
        "RoomMessage",
        "RoomMessage",
    )
    .await;
    assert!(
        fanout_error.is_err(),
        "outbox enqueue failure must escape the fanout helper"
    );
    failed
        .rollback()
        .await
        .expect("rollback failed outbox savepoint");

    for table in [
        "federation_room_messages",
        "federation_activities",
        "federation_delivery_queue",
    ] {
        let row = outer
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                format!("SELECT COUNT(*)::BIGINT AS count FROM {table}"),
            ))
            .await
            .expect("count rolled-back outbox rows")
            .expect("count row");
        assert_eq!(
            row.try_get::<i64>("", "count").expect("read count"),
            0,
            "{table} must roll back with a failed outbox enqueue"
        );
    }

    outer
        .execute_unprepared(
            "UPDATE federation_remote_actors SET domain = 'peer.example' WHERE actor_url = 'https://peer.example/users/bob'",
        )
        .await
        .expect("make outbox target valid");
    let committed = outer
        .begin()
        .await
        .expect("begin successful outbox savepoint");
    committed
        .execute_unprepared(
            "INSERT INTO federation_room_messages (message_id) VALUES ('message-committed')",
        )
        .await
        .expect("stage committed room message");
    let fanout = crate::federation::room::fanout_to_remote_members(
        &committed,
        i32::MAX,
        "room-contract",
        "https://local.example/activities/committed",
        &serde_json::json!({"id": "https://local.example/activities/committed"}),
        "RoomMessage",
        "RoomMessage",
    )
    .await
    .expect("enqueue durable room outbox row");
    assert_eq!(fanout.enqueued, 1);
    committed
        .commit()
        .await
        .expect("commit room message and outbox");

    outer
        .execute_unprepared(
            r#"
TRUNCATE federation_delivery_queue, federation_activities RESTART IDENTITY;
INSERT INTO federation_activities
    (activity_id, user_id, activity_type, object_type, object_json, is_local, published_at)
VALUES
    ('activity-lease-1', 1, 'Create', 'Note', '{"id":"activity-lease-1"}', TRUE, NOW()),
    ('activity-lease-2', 1, 'Create', 'Note', '{"id":"activity-lease-2"}', TRUE, NOW());
INSERT INTO federation_delivery_queue
    (activity_id, target_inbox, target_domain, status, created_at, next_retry_at)
VALUES
    (1, 'https://one.example/inbox', 'one.example', 'pending', NOW() - INTERVAL '2 seconds', NOW()),
    (2, 'https://two.example/inbox', 'two.example', 'pending', NOW() - INTERVAL '1 second', NOW());
"#,
        )
        .await
        .expect("seed delivery lease rows");

    let first_token = Uuid::new_v4();
    let first = crate::federation::delivery::claim_next_delivery(&outer, first_token)
        .await
        .expect("claim first delivery")
        .expect("first delivery row");
    let first_id = first.try_get::<i32>("", "id").expect("first queue id");

    let waiting = outer
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT status, lease_token FROM federation_delivery_queue WHERE id <> 1 ORDER BY id LIMIT 1".to_string(),
        ))
        .await
        .expect("read waiting delivery")
        .expect("waiting delivery row");
    assert_eq!(waiting.try_get::<String>("", "status").unwrap(), "pending");
    assert!(
        waiting
            .try_get::<Option<Uuid>>("", "lease_token")
            .unwrap()
            .is_none()
    );

    assert!(
        crate::federation::delivery::renew_delivery_lease(&outer, first_id, first_token)
            .await
            .expect("renew live delivery lease")
    );

    let second_token = Uuid::new_v4();
    let second = crate::federation::delivery::claim_next_delivery(&outer, second_token)
        .await
        .expect("claim second delivery")
        .expect("second delivery row");
    assert_ne!(second.try_get::<i32>("", "id").unwrap(), first_id);

    outer
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "UPDATE federation_delivery_queue SET lease_expires_at = NOW() - INTERVAL '1 second' WHERE id = $1",
            [first_id.into()],
        ))
        .await
        .expect("expire crashed worker lease");
    let replacement_token = Uuid::new_v4();
    let replacement = crate::federation::delivery::claim_next_delivery(&outer, replacement_token)
        .await
        .expect("reclaim expired delivery")
        .expect("reclaimed row");
    assert_eq!(replacement.try_get::<i32>("", "id").unwrap(), first_id);
    assert_eq!(
        replacement.try_get::<String>("", "prev_status").unwrap(),
        "delivering"
    );
    assert!(
        !crate::federation::delivery::mark_delivery_delivered_if_owned(
            &outer,
            first_id,
            first_token
        )
        .await
        .expect("apply stale completion fence"),
        "old worker token must not publish an outcome after reclaim"
    );
    assert!(
        crate::federation::delivery::mark_delivery_delivered_if_owned(
            &outer,
            first_id,
            replacement_token
        )
        .await
        .expect("complete with current lease owner")
    );

    outer
        .execute_unprepared(
            r#"
TRUNCATE federation_delivery_queue, federation_activities, federation_instances,
         federation_follows, federation_channels, federation_channel_messages,
         federation_file_transfers, federation_room_messages, federation_room_members,
         federation_rooms, federation_remote_actors
         RESTART IDENTITY;

INSERT INTO federation_remote_actors (actor_url, inbox_url, domain)
VALUES
    ('https://peer.example/users/bob', 'https://peer.example/inbox', 'peer.example'),
    ('https://other.example/users/eve', 'https://other.example/inbox', 'other.example');
INSERT INTO federation_instances (domain, failure_count)
VALUES ('peer.example', 0), ('other.example', 0);
INSERT INTO federation_follows (user_id, remote_actor_id, direction, status, accepted_at)
VALUES
    (1, 1, 'outgoing', 'accepted', NOW()),
    (1, 1, 'incoming', 'accepted', NOW()),
    (1, 2, 'outgoing', 'accepted', NOW());
INSERT INTO federation_channels (channel_id, remote_actor_id, status)
VALUES
    ('channel-peer', 1, 'active'),
    ('channel-other', 2, 'active');
INSERT INTO federation_channel_messages (channel_id, message_id, payload)
VALUES ('channel-peer', 'message-history', '{"text":"keep me"}');
INSERT INTO federation_rooms (room_id, owner_actor, home_server)
VALUES
    ('room-remote', 'https://peer.example/users/bob', 'https://peer.example:8443'),
    ('room-local', 'https://local.example/users/alice', 'local.example');
INSERT INTO federation_room_messages (message_id, room_id)
VALUES ('room-message-history', 'room-remote');
INSERT INTO federation_file_transfers (channel_id, room_id, transfer_id, status)
VALUES
    ('channel-peer', NULL, 'transfer-peer', 'in-progress'),
    ('channel-other', NULL, 'transfer-other', 'in-progress'),
    ('', 'room-remote', 'transfer-room-remote', 'in-progress'),
    ('', 'room-local', 'transfer-room-local', 'in-progress');
INSERT INTO federation_room_members (room_id, actor_url, is_local, membership_status)
VALUES
    ('room-remote', 'https://peer.example/users/bob', FALSE, 'active'),
    ('room-remote', 'https://peer.example:8443/users/uncached', FALSE, 'pending'),
    ('room-remote', 'https://other.example/users/eve', FALSE, 'active'),
    ('room-remote', 'https://local.example/users/alice', TRUE, 'active'),
    ('room-local', 'https://peer.example/users/bob', FALSE, 'active'),
    ('room-local', 'https://local.example/users/alice', TRUE, 'active');
INSERT INTO federation_activities
    (activity_id, user_id, activity_type, object_type, object_json, is_local, published_at)
SELECT
    'activity-failure-' || n,
    CASE WHEN n = 6 THEN 2 ELSE 1 END,
    'Create',
    'Note',
    json_build_object('id', 'activity-failure-' || n),
    TRUE,
    NOW()
FROM generate_series(1, 10) AS n;
INSERT INTO federation_delivery_queue
    (activity_id, target_inbox, target_domain, status, created_at, next_retry_at, error_message)
VALUES
    (1, 'https://peer.example/inbox/1', 'peer.example', 'pending', NOW(), NOW(), NULL),
    (2, 'https://peer.example/inbox/2', 'peer.example', 'pending', NOW(), NOW(), NULL),
    (3, 'https://peer.example/inbox/3', 'peer.example', 'pending', NOW(), NOW(), NULL),
    (4, 'https://peer.example/inbox/4', 'peer.example', 'pending', NOW(), NOW(), NULL),
    (5, 'https://peer.example/inbox/rejected', 'peer.example', 'pending', NOW(), NOW(), NULL),
    (6, 'https://peer.example/inbox/extra', 'peer.example', 'pending', NOW(), NOW(), NULL),
    (7, 'https://other.example/inbox', 'other.example', 'pending', NOW(), NOW(), NULL),
    (8, 'https://peer.example/inbox/completed', 'peer.example', 'delivered', NOW(), NULL, NULL),
    (9, 'https://peer.example/inbox/already-cancelled', 'peer.example', 'dead', NOW(), NULL,
     'cancelled: existing teardown'),
    (10, 'https://peer.example/inbox/local-failure', 'peer.example', 'dead',
     NOW() - INTERVAL '90 days', NULL, 'Key load failed: decrypt');
"#,
        )
        .await
        .expect("seed domain relationship revocation contract");

    // Claim a queue row and hand the settlement a live lease token.
    async fn claim_for_settlement(
        outer: &sea_orm::DatabaseTransaction,
        queue_id: i32,
    ) -> uuid::Uuid {
        let token = Uuid::new_v4();
        outer
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                r#"UPDATE federation_delivery_queue
                   SET status = 'delivering', lease_token = $2,
                       lease_expires_at = NOW() + INTERVAL '10 minutes'
                   WHERE id = $1"#,
                [queue_id.into(), token.into()],
            ))
            .await
            .expect("claim delivery for failure settlement contract");
        token
    }

    async fn active_channel_count(outer: &sea_orm::DatabaseTransaction) -> i64 {
        outer
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                "SELECT COUNT(*)::BIGINT AS count FROM federation_channels WHERE status = 'active'"
                    .to_string(),
            ))
            .await
            .expect("count active channels")
            .expect("active channel count row")
            .try_get::<i64>("", "count")
            .unwrap()
    }

    // Phase 1 — an unreachable streak accumulates without touching relationships.
    for queue_id in 1..=4 {
        let token = claim_for_settlement(&outer, queue_id).await;
        let settlement = crate::federation::delivery::settle_remote_delivery_failure(
            &outer,
            queue_id,
            token,
            "peer.example",
            1,
            "HTTP 503 from peer",
            crate::federation::delivery::RemoteDeliveryFailureDisposition::RetryAfter(60),
            true,
        )
        .await
        .expect("settle confirmed remote HTTP failure");

        assert!(settlement.applied);
        assert!(settlement.counted_toward_streak);
        assert_eq!(settlement.consecutive_failures, queue_id);
        assert!(!settlement.relationships_revoked);
        assert_eq!(active_channel_count(&outer).await, 2);
    }

    // Phase 2 — a permanent rejection proves the peer answered. It must leave the
    // streak untouched in both directions: no increment, no reset.
    let token = claim_for_settlement(&outer, 5).await;
    let rejected = crate::federation::delivery::settle_remote_delivery_failure(
        &outer,
        5,
        token,
        "peer.example",
        1,
        "PERMANENT HTTP 404: not_found",
        crate::federation::delivery::RemoteDeliveryFailureDisposition::Dead,
        false,
    )
    .await
    .expect("settle permanent peer rejection");
    assert!(rejected.applied);
    assert!(!rejected.counted_toward_streak);
    assert!(!rejected.relationships_revoked);
    assert_eq!(rejected.consecutive_failures, 4);
    let after_reject = outer
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            r#"SELECT failure_count, (failing_since IS NULL) AS streak_cleared
               FROM federation_instances WHERE domain = 'peer.example'"#
                .to_string(),
        ))
        .await
        .expect("read health after permanent rejection")
        .expect("peer instance row after rejection");
    assert_eq!(after_reject.try_get::<i32>("", "failure_count").unwrap(), 4);
    assert!(!after_reject.try_get::<bool>("", "streak_cleared").unwrap());

    // 单靠次数不能撤销。worker 每 tick `LIMIT 1`，次数闸门必须配 streak 窗口。
    outer
        .execute_unprepared(
            "UPDATE federation_instances SET failure_count = 500, failing_since = NOW()
             WHERE domain = 'peer.example';",
        )
        .await
        .expect("simulate an instantaneous failure burst");
    let token = claim_for_settlement(&outer, 6).await;
    let burst = crate::federation::delivery::settle_remote_delivery_failure(
        &outer,
        6,
        token,
        "peer.example",
        1,
        "Request failed: connection refused",
        crate::federation::delivery::RemoteDeliveryFailureDisposition::RetryAfter(60),
        true,
    )
    .await
    .expect("settle burst failure");
    assert_eq!(burst.consecutive_failures, 501);
    assert!(burst.streak_secs < 60);
    assert!(
        !burst.relationships_revoked,
        "a burst inside one tick must never revoke, however high the count"
    );
    assert_eq!(active_channel_count(&outer).await, 2);

    // Phase 4 — elapsed time alone must not revoke either.
    outer
        .execute_unprepared(
            "UPDATE federation_instances
             SET failure_count = 3, failing_since = NOW() - INTERVAL '30 days'
             WHERE domain = 'peer.example';",
        )
        .await
        .expect("simulate a long but sparse failure streak");
    let token = claim_for_settlement(&outer, 6).await;
    let sparse = crate::federation::delivery::settle_remote_delivery_failure(
        &outer,
        6,
        token,
        "peer.example",
        2,
        "Request failed: connection refused",
        crate::federation::delivery::RemoteDeliveryFailureDisposition::RetryAfter(60),
        true,
    )
    .await
    .expect("settle sparse failure");
    assert_eq!(sparse.consecutive_failures, 4);
    assert!(sparse.streak_secs > 29 * 24 * 60 * 60);
    assert!(
        !sparse.relationships_revoked,
        "an old streak with few failures must not revoke"
    );
    assert_eq!(active_channel_count(&outer).await, 2);

    // Phase 5 — sustained count *and* a week-long streak together do revoke.
    outer
        .execute_unprepared(
            "UPDATE federation_instances
             SET failure_count = 19, failing_since = NOW() - INTERVAL '8 days'
             WHERE domain = 'peer.example';",
        )
        .await
        .expect("simulate a sustained week-long outage");
    let token = claim_for_settlement(&outer, 6).await;
    let settlement = crate::federation::delivery::settle_remote_delivery_failure(
        &outer,
        6,
        token,
        "peer.example",
        3,
        "Request failed: connection refused",
        crate::federation::delivery::RemoteDeliveryFailureDisposition::RetryAfter(60),
        true,
    )
    .await
    .expect("settle the failure that crosses both thresholds");
    assert!(settlement.applied);
    assert_eq!(settlement.consecutive_failures, 20);
    assert!(settlement.relationships_revoked);
    assert_eq!(settlement.follows_removed, 2);
    assert_eq!(settlement.channels_closed, 1);
    assert_eq!(settlement.room_members_removed, 4);
    assert_eq!(settlement.transfers_cancelled, 2);
    // Rows 1-4 and 6 only. The delivered row, the already-cancelled row, the
    // permanently rejected row and the 90-day-old local dead-letter are all
    // terminal already and must be left alone.
    assert_eq!(settlement.deliveries_cancelled, 5);
    // Every owner of a cancelled row is reported so the caller can notify them;
    // the bulk sweep never reaches the per-row dead-letter path.
    assert_eq!(settlement.cancelled_owners, vec![(1, 4), (2, 1)]);

    // Revocation restarts the clock: a re-established relationship gets a fresh
    // count *and* a fresh window before it can ever be torn down again.
    let instance = outer
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            r#"SELECT failure_count, (failing_since IS NULL) AS streak_cleared
               FROM federation_instances WHERE domain = 'peer.example'"#
                .to_string(),
        ))
        .await
        .expect("read reset failure streak")
        .expect("peer instance row");
    assert_eq!(instance.try_get::<i32>("", "failure_count").unwrap(), 0);
    assert!(instance.try_get::<bool>("", "streak_cleared").unwrap());

    let relationship_state = outer
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            r#"SELECT
                 (SELECT COUNT(*) FROM federation_follows f
                  JOIN federation_remote_actors ra ON ra.id = f.remote_actor_id
                  WHERE ra.domain = 'peer.example')::BIGINT AS target_follows,
                 (SELECT COUNT(*) FROM federation_channels c
                  JOIN federation_remote_actors ra ON ra.id = c.remote_actor_id
                  WHERE ra.domain = 'peer.example' AND c.status = 'closed')::BIGINT AS closed_channels,
                 (SELECT COUNT(*) FROM federation_room_members
                  WHERE is_local = FALSE
                    AND LOWER(regexp_replace(
                          split_part(regexp_replace(BTRIM(actor_url), '^https?://', '', 'i'), '/', 1),
                          ':[0-9]+$', ''
                        )) = 'peer.example')::BIGINT AS target_members,
                 (SELECT COUNT(*) FROM federation_room_members
                  WHERE room_id = 'room-remote' AND is_local = TRUE)::BIGINT AS local_remote_room_members,
                 (SELECT COUNT(*) FROM federation_room_members
                  WHERE room_id = 'room-local' AND is_local = TRUE)::BIGINT AS local_local_room_members,
                 (SELECT COUNT(*) FROM federation_channel_messages
                  WHERE message_id = 'message-history')::BIGINT AS preserved_channel_messages,
                 (SELECT COUNT(*) FROM federation_room_messages
                  WHERE message_id = 'room-message-history')::BIGINT AS preserved_room_messages,
                 (SELECT COUNT(*) FROM federation_delivery_queue
                  WHERE target_domain = 'peer.example'
                    AND status IN ('pending', 'delivering'))::BIGINT AS unfinished_deliveries,
                 (SELECT COUNT(*) FROM federation_delivery_queue
                  WHERE target_domain = 'peer.example'
                    AND error_message ILIKE 'cancelled: federation relationship revoked%')::BIGINT AS cancelled_deliveries,
                 (SELECT COUNT(*) FROM federation_delivery_queue
                  WHERE target_domain = 'peer.example'
                    AND status = 'delivered')::BIGINT AS preserved_completed_deliveries,
                 (SELECT COUNT(*) FROM federation_delivery_queue
                  WHERE target_inbox = 'https://peer.example/inbox/already-cancelled'
                    AND status = 'dead'
                    AND error_message = 'cancelled: existing teardown')::BIGINT AS preserved_cancelled_delivery,
                 (SELECT COUNT(*) FROM federation_delivery_queue
                  WHERE target_inbox = 'https://peer.example/inbox/local-failure'
                    AND status = 'dead'
                    AND error_message = 'Key load failed: decrypt')::BIGINT AS preserved_local_dead_letter,
                 (SELECT COUNT(*) FROM federation_delivery_queue
                  WHERE target_inbox = 'https://peer.example/inbox/rejected'
                    AND status = 'dead'
                    AND error_message = 'PERMANENT HTTP 404: not_found')::BIGINT AS preserved_peer_rejection"#
                .to_string(),
        ))
        .await
        .expect("read revoked relationship state")
        .expect("relationship state row");
    assert_eq!(
        relationship_state
            .try_get::<i64>("", "target_follows")
            .unwrap(),
        0
    );
    assert_eq!(
        relationship_state
            .try_get::<i64>("", "closed_channels")
            .unwrap(),
        1
    );
    assert_eq!(
        relationship_state
            .try_get::<i64>("", "target_members")
            .unwrap(),
        0
    );
    assert_eq!(
        relationship_state
            .try_get::<i64>("", "local_remote_room_members")
            .unwrap(),
        0
    );
    assert_eq!(
        relationship_state
            .try_get::<i64>("", "local_local_room_members")
            .unwrap(),
        1
    );
    assert_eq!(
        relationship_state
            .try_get::<i64>("", "preserved_channel_messages")
            .unwrap(),
        1
    );
    assert_eq!(
        relationship_state
            .try_get::<i64>("", "preserved_room_messages")
            .unwrap(),
        1
    );
    assert_eq!(
        relationship_state
            .try_get::<i64>("", "unfinished_deliveries")
            .unwrap(),
        0
    );
    assert_eq!(
        relationship_state
            .try_get::<i64>("", "cancelled_deliveries")
            .unwrap(),
        5
    );
    assert_eq!(
        relationship_state
            .try_get::<i64>("", "preserved_completed_deliveries")
            .unwrap(),
        1
    );
    assert_eq!(
        relationship_state
            .try_get::<i64>("", "preserved_cancelled_delivery")
            .unwrap(),
        1
    );
    // A dead-letter that failed for a *local* reason keeps its real cause and its
    // eligibility for `retry_all_dead_for_user`, which skips `cancelled:` rows.
    // Relabelling it would both misattribute the failure and strand it forever.
    assert_eq!(
        relationship_state
            .try_get::<i64>("", "preserved_local_dead_letter")
            .unwrap(),
        1
    );
    assert_eq!(
        relationship_state
            .try_get::<i64>("", "preserved_peer_rejection")
            .unwrap(),
        1
    );

    let unrelated_state = outer
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            r#"SELECT
                 (SELECT COUNT(*) FROM federation_follows f
                  JOIN federation_remote_actors ra ON ra.id = f.remote_actor_id
                  WHERE ra.domain = 'other.example' AND f.status = 'accepted')::BIGINT AS accepted_follows,
                 (SELECT COUNT(*) FROM federation_channels c
                  JOIN federation_remote_actors ra ON ra.id = c.remote_actor_id
                  WHERE ra.domain = 'other.example' AND c.status = 'active')::BIGINT AS active_channels,
                 (SELECT COUNT(*) FROM federation_room_members
                  WHERE actor_url LIKE 'https://other.example/%'
                    AND membership_status = 'active')::BIGINT AS active_members,
                 (SELECT COUNT(*) FROM federation_file_transfers
                  WHERE transfer_id = 'transfer-other' AND status = 'in-progress')::BIGINT AS active_transfers,
                 (SELECT COUNT(*) FROM federation_file_transfers
                  WHERE transfer_id = 'transfer-room-local' AND status = 'in-progress')::BIGINT AS active_local_room_transfers,
                 (SELECT COUNT(*) FROM federation_file_transfers
                  WHERE transfer_id IN ('transfer-peer', 'transfer-room-remote')
                    AND status = 'cancelled')::BIGINT AS cancelled_target_transfers,
                 (SELECT COUNT(*) FROM federation_delivery_queue
                  WHERE target_domain = 'other.example' AND status = 'pending')::BIGINT AS pending_deliveries"#
                .to_string(),
        ))
        .await
        .expect("read unrelated domain state")
        .expect("unrelated state row");
    for column in [
        "accepted_follows",
        "active_channels",
        "active_members",
        "active_transfers",
        "active_local_room_transfers",
        "pending_deliveries",
    ] {
        assert_eq!(unrelated_state.try_get::<i64>("", column).unwrap(), 1);
    }
    assert_eq!(
        unrelated_state
            .try_get::<i64>("", "cancelled_target_transfers")
            .unwrap(),
        2
    );

    outer
        .execute_unprepared(
            r#"
UPDATE federation_instances
SET failure_count = 19, failing_since = NOW() - INTERVAL '8 days'
WHERE domain = 'other.example';
UPDATE federation_delivery_queue
SET status = 'delivering', lease_token = '00000000-0000-0000-0000-000000000001',
    lease_expires_at = NOW() + INTERVAL '10 minutes'
WHERE target_domain = 'other.example';
"#,
        )
        .await
        .expect("prepare success streak reset contract");
    assert!(
        crate::federation::delivery::settle_remote_delivery_success(
            &outer,
            7,
            Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap(),
            "other.example",
        )
        .await
        .expect("settle successful remote delivery")
    );
    // One success clears both halves of the gate, even from the very edge of it.
    let reset = outer
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            r#"SELECT failure_count, (failing_since IS NULL) AS streak_cleared
               FROM federation_instances WHERE domain = 'other.example'"#
                .to_string(),
        ))
        .await
        .expect("read success reset")
        .expect("other instance row");
    assert_eq!(reset.try_get::<i32>("", "failure_count").unwrap(), 0);
    assert!(reset.try_get::<bool>("", "streak_cleared").unwrap());

    outer
        .execute_unprepared(
            r#"
UPDATE federation_instances
SET failure_count = 3, failing_since = NOW() - INTERVAL '2 days'
WHERE domain = 'other.example';
INSERT INTO federation_activities
    (activity_id, user_id, activity_type, object_type, object_json, is_local, published_at)
VALUES
    ('activity-stale-success', 1, 'Create', 'Note', '{"id":"activity-stale-success"}', TRUE, NOW());
INSERT INTO federation_delivery_queue
    (activity_id, target_inbox, target_domain, status, lease_token, lease_expires_at, created_at)
VALUES
    (11, 'https://other.example/stale', 'other.example', 'delivering',
     '00000000-0000-0000-0000-000000000002', NOW() + INTERVAL '10 minutes', NOW());
"#,
        )
        .await
        .expect("prepare stale success settlement contract");
    assert!(
        !crate::federation::delivery::settle_remote_delivery_success(
            &outer,
            11,
            Uuid::parse_str("00000000-0000-0000-0000-000000000003").unwrap(),
            "other.example",
        )
        .await
        .expect("reject stale successful delivery settlement")
    );
    // A reclaimed/cancelled lease cannot launder a domain back to healthy.
    let stale_health = outer
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            r#"SELECT failure_count, (failing_since IS NULL) AS streak_cleared
               FROM federation_instances WHERE domain = 'other.example'"#
                .to_string(),
        ))
        .await
        .expect("read health after stale success")
        .expect("other instance health row");
    assert_eq!(stale_health.try_get::<i32>("", "failure_count").unwrap(), 3);
    assert!(!stale_health.try_get::<bool>("", "streak_cleared").unwrap());

    outer
        .rollback()
        .await
        .expect("rollback isolated federation contract tables");
}

/// Federation FK heal against real PostgreSQL (report-only unless
/// `MYRIAD_FEDERATION_APPLY_FKS` is set): the set-based catalog + orphan
/// queries must run cleanly and be repeatable.
#[tokio::test]
async fn federation_fk_heal_runs_against_real_catalog() {
    let Some(url) = crate::db::test_url(&["MYRIAD_SCHEMA_DRIFT_DB"]) else {
        eprintln!("skipping: set MYRIAD_SCHEMA_DRIFT_DB to run the federation FK heal");
        return;
    };

    // In `public`, as `migrations_leave_no_schema_drift`: every turn.
    let _turn = crate::db::SCHEMA_WORK
        .acquire_many(2)
        .await
        .expect("never closed");
    let db = sea_orm::Database::connect(&url)
        .await
        .expect("connect to the drift-check database");
    crate::db::Migrator::up(&db, None)
        .await
        .expect("migrations must apply");
    for _ in 0..2 {
        super::ensure_heals::ensure_federation_foreign_keys(&db)
            .await
            .expect("federation FK heal must succeed");
    }
}

/// The retired reading progress leaves an old database and the heal is a no-op
/// once it is gone. Runs in its own schema.
#[tokio::test]
async fn retired_columns_are_dropped_once() {
    use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseBackend, Statement};
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        eprintln!("skipping: set MYRIAD_MEDIA_TEST_DATABASE_URL to run the retired column heal");
        return;
    };
    let schema = format!("retired_cols_{}", uuid::Uuid::new_v4().simple());
    let admin = Database::connect(&url).await.expect("connect test db");
    let _turn = crate::db::SCHEMA_WORK
        .acquire()
        .await
        .expect("never closed");
    admin
        .execute_unprepared(&format!("CREATE SCHEMA {schema}"))
        .await
        .expect("create test schema");
    let mut options = ConnectOptions::new(url);
    options
        .set_schema_search_path(&schema)
        .max_connections(1)
        .sqlx_logging(false);
    let db = Database::connect(options)
        .await
        .expect("connect test schema");
    db.execute_unprepared(
        "CREATE TABLE phantasi_user_states (id serial PRIMARY KEY, is_read boolean, read_progress real);
         INSERT INTO phantasi_user_states (is_read, read_progress) VALUES (true, 40)",
    )
    .await
    .expect("old shape");
    let first = super::ensure_heals::drop_retired_columns(&db).await;
    let second = super::ensure_heals::drop_retired_columns(&db).await;
    let left = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT count(*) AS n FROM information_schema.columns
              WHERE table_schema = current_schema() AND table_name = 'phantasi_user_states'
                AND column_name = 'read_progress'",
        ))
        .await
        .expect("read catalog")
        .expect("one row")
        .try_get::<i64>("", "n")
        .expect("count");
    let rows = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT count(*) AS n FROM phantasi_user_states WHERE is_read",
        ))
        .await
        .expect("read rows")
        .expect("one row")
        .try_get::<i64>("", "n")
        .expect("count");

    admin
        .execute_unprepared(&format!("DROP SCHEMA {schema} CASCADE"))
        .await
        .expect("drop test schema");
    first.expect("drops the column");
    second.expect("a second run finds nothing to drop");
    assert_eq!(left, 0);
    assert_eq!(rows, 1);
}

/// The support floor lets a new database through, again after a first start
/// cut off before startup wrote its mark, and refuses one with migration
/// history but no 0.6.1 mark. Runs in its own schema.
#[tokio::test]
async fn the_support_floor_refuses_an_unmarked_old_database() {
    use sea_orm::{ConnectOptions, ConnectionTrait, Database};
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        eprintln!("skipping: set MYRIAD_MEDIA_TEST_DATABASE_URL to run the support floor check");
        return;
    };
    let schema = format!("floor_test_{}", uuid::Uuid::new_v4().simple());
    let admin = Database::connect(&url).await.expect("connect test db");
    let _turn = crate::db::SCHEMA_WORK
        .acquire()
        .await
        .expect("never closed");
    admin
        .execute_unprepared(&format!("CREATE SCHEMA {schema}"))
        .await
        .expect("create test schema");
    let mut options = ConnectOptions::new(url);
    options
        .set_schema_search_path(&schema)
        .max_connections(1)
        .sqlx_logging(false);
    let db = Database::connect(options)
        .await
        .expect("connect test schema");
    db.execute_unprepared(
        "CREATE TABLE seaql_migrations (version varchar PRIMARY KEY, applied_at bigint NOT NULL);
         INSERT INTO seaql_migrations VALUES ('m20240101_000001_initial_schema', 0)",
    )
    .await
    .expect("old history");
    let refused = crate::db::Migrator::up(&db, None).await;

    db.execute_unprepared("DROP TABLE seaql_migrations")
        .await
        .expect("clear history");
    let fresh = crate::db::Migrator::up(&db, None).await;
    // Migrations committed, startup never finished: the next start goes on.
    let restarted = crate::db::Migrator::up(&db, None).await;

    admin
        .execute_unprepared(&format!("DROP SCHEMA {schema} CASCADE"))
        .await
        .expect("drop test schema");
    let error = refused.expect_err("an unmarked old database is refused");
    assert!(
        error.to_string().contains("upgrade to 0.6.1 first"),
        "{error}"
    );
    fresh.expect("a new database migrates");
    restarted.expect("a new database cut off after migrating starts again");
}

/// A database still holding the old media job table starts only once that
/// job finished. Runs in its own schema.
#[tokio::test]
async fn an_unfinished_media_upgrade_is_refused() {
    use sea_orm::{ConnectOptions, ConnectionTrait, Database};
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        eprintln!("skipping: set MYRIAD_MEDIA_TEST_DATABASE_URL to run the media upgrade guard");
        return;
    };
    let schema = format!("media_guard_test_{}", uuid::Uuid::new_v4().simple());
    let admin = Database::connect(&url).await.expect("connect test db");
    let _turn = crate::db::SCHEMA_WORK
        .acquire()
        .await
        .expect("never closed");
    admin
        .execute_unprepared(&format!("CREATE SCHEMA {schema}"))
        .await
        .expect("create test schema");
    let mut options = ConnectOptions::new(url);
    options
        .set_schema_search_path(&schema)
        .max_connections(1)
        .sqlx_logging(false);
    let db = Database::connect(options)
        .await
        .expect("connect test schema");
    db.execute_unprepared(
        "CREATE TABLE media_migration_jobs (id SERIAL PRIMARY KEY, source_kind TEXT NOT NULL,
             source_key TEXT NOT NULL, error_code TEXT, cursor TEXT);
         INSERT INTO media_migration_jobs (source_kind, source_key, cursor)
             VALUES ('upgrade', 'platform_media_v2', 'not json')",
    )
    .await
    .expect("old job table");
    let malformed = crate::db::Migrator::up(&db, None).await;
    db.execute_unprepared(
        r#"UPDATE media_migration_jobs SET cursor = '{"revision":4,"complete":false}'"#,
    )
    .await
    .expect("running job");
    let running = crate::db::Migrator::up(&db, None).await;
    let running_with_approval =
        crate::db::Migrator::up_after_media_preflight(&db, None, true).await;
    // Scanned through, left retrying files that are not on the volume.
    db.execute_unprepared(
        r#"UPDATE media_migration_jobs SET cursor = '{"revision":4,"complete":false,"retrying":true}';
           INSERT INTO media_migration_jobs (source_kind, source_key, error_code)
               VALUES ('upgrade_failure', '1:0:7', 'MEDIA_MISSING')"#,
    )
    .await
    .expect("job left with missing files");
    let only_missing = crate::db::Migrator::up(&db, None).await;
    db.execute_unprepared("DELETE FROM media_migration_jobs WHERE source_kind = 'upgrade_failure'")
        .await
        .expect("clear failures");
    db.execute_unprepared(
        r#"UPDATE media_migration_jobs SET cursor = '{"revision":4,"complete":true}'"#,
    )
    .await
    .expect("finished job");
    let finished = crate::db::Migrator::up(&db, None).await;

    admin
        .execute_unprepared(&format!("DROP SCHEMA {schema} CASCADE"))
        .await
        .expect("drop test schema");
    for refused in [malformed, running, running_with_approval] {
        let error = refused.expect_err("an unfinished media upgrade is refused");
        assert!(error.to_string().contains("has not finished"), "{error}");
    }
    // Only the operator can say the files are gone rather than unmounted.
    let error = only_missing.expect_err("missing files wait for the operator");
    assert!(
        error.to_string().contains("1 file(s) missing")
            && error.to_string().contains("MYRIAD_ACCEPT_MISSING_MEDIA=1"),
        "{error}"
    );
    finished.expect("a finished media upgrade migrates");
}

/// 旧版本标记过的库（标记了 2026.12.15.1，没有 `words_at`）启动一次：这一列有了，
/// 已有的行是空的，版本记上新的。自己建一个库：检查只看 `public`。
#[tokio::test]
async fn a_database_marked_at_an_older_version_gets_when_words_changed() {
    use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseBackend, Statement};
    let Some(url) =
        crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL", "MYRIAD_SCHEMA_DRIFT_DB"])
    else {
        eprintln!("skipping: set MYRIAD_MEDIA_TEST_DATABASE_URL to run the upgrade check");
        return;
    };
    let _turn = crate::db::SCHEMA_WORK
        .acquire()
        .await
        .expect("never closed");
    let name = format!("myriad_upgrade_test_{}", uuid::Uuid::new_v4().simple());
    let admin = Database::connect(&url).await.expect("connect test db");
    admin
        .execute_unprepared(&format!("CREATE DATABASE {name} TEMPLATE template0"))
        .await
        .expect("create the test's own database");
    let mut own = url::Url::parse(&url).expect("a database url");
    own.set_path(&name);
    let mut options = ConnectOptions::new(own.to_string());
    options.max_connections(4).sqlx_logging(false);
    let db = Database::connect(options).await.expect("connect to it");
    crate::db::Migrator::up(&db, None).await.expect("migrate");
    db.execute_unprepared(
        "ALTER TABLE agent_memories DROP COLUMN words_at;
         CREATE TABLE IF NOT EXISTS _schema_versions (
             version TEXT PRIMARY KEY, applied_at TIMESTAMPTZ NOT NULL DEFAULT NOW());
         INSERT INTO _schema_versions (version) VALUES ('2026.12.15.1');
         INSERT INTO agent_memories (id, kind, content, speaker, source, venue, audience, \
             concepts, valid_from, created_at, updated_at) VALUES ('old', 'fact', '旧的一条', \
             'agent', 'doing', 'own', '[]', '[]', NOW(), NOW(), NOW())",
    )
    .await
    .expect("as the older version left it");

    let started = ensure_schema(&db).await;
    let row = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            format!(
                "SELECT (SELECT words_at FROM agent_memories WHERE id = 'old') AS words_at, \
                 EXISTS (SELECT 1 FROM _schema_versions WHERE version = '{}') AS marked",
                super::orchestrator::SCHEMA_VERSION
            ),
        ))
        .await;
    db.close().await.expect("close");
    admin
        .execute_unprepared(&format!("DROP DATABASE {name} WITH (FORCE)"))
        .await
        .expect("drop the test's own database");
    started.expect("an older database starts");
    let row = row.expect("the column is there").expect("one row");
    assert_eq!(
        row.try_get::<Option<chrono::DateTime<chrono::FixedOffset>>>("", "words_at")
            .expect("read"),
        None,
        "not filled when it is made"
    );
    assert!(row.try_get::<bool>("", "marked").expect("read"));
}
