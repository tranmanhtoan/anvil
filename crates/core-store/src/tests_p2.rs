use rusqlite::{Connection, params};

use crate::{BASE_MIGRATIONS, MIGRATIONS, SCHEMA_SQL, Store};

fn version(store: &Store) -> i64 {
    store
        .with_conn(|c| Ok(c.query_row("PRAGMA user_version", [], |r| r.get(0))?))
        .unwrap()
}

fn count(store: &Store, sql: &str) -> i64 {
    store
        .with_conn(|c| Ok(c.query_row(sql, [], |r| r.get(0))?))
        .unwrap()
}

#[test]
fn fresh_db_reaches_version_13() {
    let store = Store::open_in_memory().unwrap();
    assert_eq!(MIGRATIONS.len(), 13);
    assert_eq!(version(&store), 13);
}

#[test]
fn phase1_db_upgrades_with_rows_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("anvil.db");
    {
        let c = Connection::open(&db).unwrap();
        c.execute_batch(SCHEMA_SQL).unwrap();
        c.execute_batch(BASE_MIGRATIONS[0]).unwrap();
        c.execute_batch("PRAGMA user_version = 1;").unwrap();
        c.execute("INSERT INTO projects VALUES ('p1','n','/r','main',1)", [])
            .unwrap();
        c.execute(
            "INSERT INTO sessions (id, project_id, engine_id, worktree_id, worktree_path, created_at)
             VALUES ('s1','p1','mock','w','/w',2)",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO events (session_id, kind, payload_json, created_at) VALUES ('s1','error','{}',3)",
            [],
        )
        .unwrap();
        c.execute("INSERT INTO settings VALUES ('ux_tier','2')", [])
            .unwrap();
    }
    let store = Store::open(&db).unwrap();
    assert_eq!(version(&store), 13);
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM projects WHERE id='p1' AND name='n'"
        ),
        1
    );
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM sessions WHERE id='s1' AND engine_id='mock'"
        ),
        1
    );
    assert_eq!(
        count(&store, "SELECT COUNT(*) FROM events WHERE session_id='s1'"),
        1
    );
    assert_eq!(store.get_setting("ux_tier").unwrap().as_deref(), Some("2"));
    drop(store);
    let again = Store::open(&db).unwrap();
    assert_eq!(version(&again), 13);
}

#[test]
fn second_lead_violates_unique_index() {
    let store = Store::open_in_memory().unwrap();
    store
        .with_conn(|c| {
            c.execute(
                "INSERT INTO team_roster (engine_id, role, created_at) VALUES ('a','lead',1)",
                [],
            )?;
            c.execute(
                "INSERT INTO team_roster (engine_id, role, created_at) VALUES ('b','deputy',1)",
                [],
            )?;
            assert!(
                c.execute(
                    "INSERT INTO team_roster (engine_id, role, created_at) VALUES ('c','lead',1)",
                    []
                )
                .is_err()
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn probation_is_not_a_stored_status() {
    let store = Store::open_in_memory().unwrap();
    store
        .with_conn(|c| {
            assert!(
                c.execute("INSERT INTO engine_health (engine_id, status, updated_at) VALUES ('a','probation',1)", [])
                    .is_err()
            );
            c.execute("INSERT INTO engine_health (engine_id, status, updated_at) VALUES ('a','down',1)", [])?;
            Ok(())
        })
        .unwrap();
}

#[test]
fn cascades_from_project_and_session() {
    let store = Store::open_in_memory().unwrap();
    store
        .with_conn(|c| {
            c.execute("INSERT INTO projects VALUES ('p','n','/r','main',1)", [])?;
            for id in ["s1", "s2"] {
                c.execute(
                    "INSERT INTO sessions (id, project_id, engine_id, worktree_id, worktree_path, created_at)
                     VALUES (?1,'p','mock','w','/w',2)",
                    params![id],
                )?;
            }
            c.execute("INSERT INTO failovers (from_session_id,to_session_id,from_engine,to_engine,reason,created_at) VALUES ('s1','s2','a','b','quota',3)", [])?;
            c.execute("INSERT INTO knowledge_runs (id, project_id, state, started_at) VALUES ('k','p','done',1)", [])?;
            c.execute("INSERT INTO knowledge_chunks (run_id,path,start_line,end_line,content_hash,provenance,basis,outcome,text) VALUES ('k','a.rs',1,2,'h','human','none','kept','hello world')", [])?;
            let id = c.last_insert_rowid();
            c.execute("INSERT INTO knowledge_fts(rowid, text) SELECT id, text FROM knowledge_chunks WHERE id = ?1", params![id])?;
            c.execute("INSERT INTO ai_line_ledger VALUES ('p','a.rs',-5,'s1','mock',1)", [])?;
            c.execute("DELETE FROM sessions WHERE id='s2'", [])?;
            assert_eq!(c.query_row("SELECT COUNT(*) FROM failovers", [], |r| r.get::<_, i64>(0))?, 0);
            c.execute("DELETE FROM projects WHERE id='p'", [])?;
            for t in ["knowledge_runs", "knowledge_chunks", "ai_line_ledger"] {
                assert_eq!(c.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get::<_, i64>(0))?, 0, "{t}");
            }
            Ok(())
        })
        .unwrap();
}

#[test]
fn fts_external_content_round_trip_and_trigger() {
    let store = Store::open_in_memory().unwrap();
    store
        .with_conn(|c| {
            c.execute("INSERT INTO projects VALUES ('p','n','/r','main',1)", [])?;
            c.execute("INSERT INTO knowledge_runs (id, project_id, state, started_at) VALUES ('k','p','done',1)", [])?;
            c.execute("INSERT INTO knowledge_chunks (run_id,path,start_line,end_line,content_hash,provenance,basis,outcome,text) VALUES ('k','a.rs',1,2,'h','human','none','kept','needle haystack')", [])?;
            let id = c.last_insert_rowid();
            c.execute(
                "INSERT INTO knowledge_fts(rowid, text) SELECT id, text FROM knowledge_chunks WHERE id = ?1 AND outcome = 'kept'",
                params![id],
            )?;
            let hits = |c: &Connection| {
                c.query_row("SELECT COUNT(*) FROM knowledge_fts WHERE knowledge_fts MATCH 'needle'", [], |r| r.get::<_, i64>(0))
            };
            assert_eq!(hits(c)?, 1);
            // Cascade delete from the run fires the AFTER DELETE trigger and removes the FTS row.
            c.execute("DELETE FROM knowledge_runs WHERE id='k'", [])?;
            assert_eq!(hits(c)?, 0);
            let check: String = c.query_row(
                "INSERT INTO knowledge_fts(knowledge_fts) VALUES ('integrity-check') RETURNING 'ok'",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(check, "ok");
            Ok(())
        })
        .unwrap();
}

#[test]
fn ledger_stores_signed_hashes() {
    let store = Store::open_in_memory().unwrap();
    store
        .with_conn(|c| {
            c.execute("INSERT INTO projects VALUES ('p','n','/r','main',1)", [])?;
            let h = u64::MAX as i64;
            c.execute(
                "INSERT INTO ai_line_ledger VALUES ('p','a',?1,NULL,NULL,1)",
                params![h],
            )?;
            let back: i64 =
                c.query_row("SELECT line_hash FROM ai_line_ledger", [], |r| r.get(0))?;
            assert_eq!(back as u64, u64::MAX);
            Ok(())
        })
        .unwrap();
}

#[test]
fn tokens_store_hash_only_throttle_last_used_and_revoke() {
    use anvil_protocol::TokenScope;
    let store = Store::open_in_memory().unwrap();
    let hash = "a".repeat(64);
    let id = store
        .create_token("phone", TokenScope::Viewer, &hash, 1_000)
        .unwrap();
    assert_eq!(
        store.resolve_token(&hash, 1_000).unwrap(),
        Some(TokenScope::Viewer)
    );
    assert_eq!(store.resolve_token(&"b".repeat(64), 1_000).unwrap(), None);
    // within a minute the stored value does not move; after a minute it does
    store.resolve_token(&hash, 1_030).unwrap();
    assert_eq!(store.list_tokens().unwrap()[0].last_used_at, Some(1_000));
    store.resolve_token(&hash, 1_060).unwrap();
    assert_eq!(store.list_tokens().unwrap()[0].last_used_at, Some(1_060));
    // the table holds the hash and no secret column
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM api_tokens WHERE token_sha256 = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'"
        ),
        1
    );
    store.revoke_token(&id, 2_000).unwrap();
    store.revoke_token(&id, 2_001).unwrap();
    store.revoke_token("missing", 2_001).unwrap();
    assert_eq!(store.resolve_token(&hash, 3_000).unwrap(), None);
    assert_eq!(store.list_tokens().unwrap()[0].revoked_at, Some(2_000));
    for bad in ["", "   ", &"x".repeat(65)] {
        assert!(
            store
                .create_token(bad, TokenScope::Admin, &"c".repeat(64), 1)
                .is_err()
        );
    }
}

#[test]
fn fleet_instances_round_trip_with_unique_names() {
    let store = Store::open_in_memory().unwrap();
    let a = store
        .create_fleet_instance("box", "https://a.example:7700", Some("PEM"), false, 5)
        .unwrap();
    assert!(matches!(
        store.create_fleet_instance("box", "https://b.example", None, false, 6),
        Err(crate::StoreError::Conflict(_))
    ));
    let row = store.get_fleet_instance(&a.id).unwrap();
    assert_eq!(row.ca_pem.as_deref(), Some("PEM"));
    assert_eq!(store.list_fleet_instances().unwrap(), vec![a.clone()]);
    assert!(store.delete_fleet_instance(&a.id).unwrap());
    assert!(!store.delete_fleet_instance(&a.id).unwrap());
    assert!(matches!(
        store.get_fleet_instance(&a.id),
        Err(crate::StoreError::NotFound(_))
    ));
}
