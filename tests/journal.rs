use rusqlite::Connection;
use soo::{
    journal::{Journal, JournalError, Summary},
    model::Traffic,
};
use std::process::Command;
use tempfile::TempDir;

const SCOPE: &str = "synthetic-panel-node-scope";
fn traffic() -> Vec<Traffic> {
    vec![
        Traffic {
            user_id: 7,
            u: 100,
            d: 200,
        },
        Traffic {
            user_id: 8,
            u: 300,
            d: 400,
        },
    ]
}

#[test]
fn pending_survives_restart_and_acknowledgement_deletes_payload() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("traffic.db");
    let id = {
        let mut journal = Journal::open(&path, SCOPE).unwrap();
        journal.stage(&traffic()).unwrap()
    };
    let mut journal = Journal::open(&path, SCOPE).unwrap();
    let pending = journal.pending().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, id);
    assert_eq!(pending[0].traffic, traffic());
    assert_eq!(
        journal.summary().unwrap(),
        Summary {
            pending: 1,
            quarantined: 0
        }
    );
    journal.mark_sending(id).unwrap();
    assert!(journal.pending().unwrap().is_empty());
    journal.acknowledge(id).unwrap();
    assert_eq!(
        journal.summary().unwrap(),
        Summary {
            pending: 0,
            quarantined: 0
        }
    );
    drop(journal);
    let connection = Connection::open(&path).unwrap();
    let count: i64 = connection
        .query_row("SELECT COUNT(*) FROM traffic", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
    let count: i64 = connection
        .query_row("SELECT COUNT(*) FROM batches", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn sending_and_explicit_quarantine_never_become_pending() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("traffic.db");
    let (uncertain, known) = {
        let mut journal = Journal::open(&path, SCOPE).unwrap();
        let uncertain = journal.stage(&traffic()).unwrap();
        journal.mark_sending(uncertain).unwrap();
        let known = journal.stage(&traffic()).unwrap();
        (uncertain, known)
    };
    let mut journal = Journal::open(&path, SCOPE).unwrap();
    assert_eq!(
        journal.summary().unwrap(),
        Summary {
            pending: 1,
            quarantined: 1
        }
    );
    assert_eq!(journal.pending().unwrap()[0].id, known);
    assert_eq!(journal.mark_sending(uncertain), Err(JournalError::State));
    assert_eq!(journal.acknowledge(uncertain), Err(JournalError::State));
    journal.mark_sending(known).unwrap();
    journal.quarantine(known).unwrap();
    assert!(journal.pending().unwrap().is_empty());
    drop(journal);
    assert_eq!(
        Journal::open(&path, SCOPE).unwrap().summary().unwrap(),
        Summary {
            pending: 0,
            quarantined: 2
        }
    );
}

#[test]
fn state_changes_cannot_skip_or_repeat_critical_transitions() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("traffic.db");
    let mut journal = Journal::open(&path, SCOPE).unwrap();
    let id = journal.stage(&traffic()).unwrap();
    assert_eq!(journal.acknowledge(id), Err(JournalError::State));
    assert_eq!(journal.quarantine(id), Err(JournalError::State));
    assert_eq!(journal.mark_sending(id + 1), Err(JournalError::State));
    journal.mark_sending(id).unwrap();
    assert_eq!(journal.mark_sending(id), Err(JournalError::State));
    journal.acknowledge(id).unwrap();
    assert_eq!(journal.acknowledge(id), Err(JournalError::State));
    assert!(journal.stage(&traffic()).unwrap() > id);
}

#[test]
fn wrong_scope_cannot_read_or_recover_other_nodes_batches() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("traffic.db");
    let mut journal = Journal::open(&path, SCOPE).unwrap();
    let id = journal.stage(&traffic()).unwrap();
    journal.mark_sending(id).unwrap();
    drop(journal);
    assert!(matches!(
        Journal::open(&path, "other-synthetic-scope"),
        Err(JournalError::Scope)
    ));
    let connection = Connection::open(&path).unwrap();
    let state: String = connection
        .query_row("SELECT state FROM batches WHERE id=?1", [id], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(state, "sending");
    drop(connection);
    assert_eq!(
        Journal::open(&path, SCOPE)
            .unwrap()
            .summary()
            .unwrap()
            .quarantined,
        1
    );
}

#[test]
fn invalid_batch_is_atomic_and_integer_boundaries_are_preserved() {
    let dir = TempDir::new().unwrap();
    let mut journal = Journal::open(&dir.path().join("traffic.db"), SCOPE).unwrap();
    for rows in [
        vec![],
        vec![Traffic {
            user_id: 0,
            u: 0,
            d: 0,
        }],
        vec![Traffic {
            user_id: u64::MAX,
            u: 0,
            d: 0,
        }],
        vec![Traffic {
            user_id: 7,
            u: u64::MAX,
            d: 0,
        }],
        vec![Traffic {
            user_id: 7,
            u: 0,
            d: u64::MAX,
        }],
        vec![traffic()[0].clone(), traffic()[0].clone()],
    ] {
        assert_eq!(journal.stage(&rows), Err(JournalError::Input));
        assert!(journal.pending().unwrap().is_empty());
    }
    let max = vec![Traffic {
        user_id: i64::MAX as u64,
        u: i64::MAX as u64,
        d: i64::MAX as u64,
    }];
    journal.stage(&max).unwrap();
    assert_eq!(journal.pending().unwrap()[0].traffic, max);
}

#[test]
fn simultaneous_open_is_rejected_and_lock_is_released() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("traffic.db");
    let journal = Journal::open(&path, SCOPE).unwrap();
    assert!(matches!(
        Journal::open(&path, SCOPE),
        Err(JournalError::Locked)
    ));
    let alias = dir.path().join(".").join("traffic.db");
    assert!(matches!(
        Journal::open(&alias, SCOPE),
        Err(JournalError::Locked)
    ));
    drop(journal);
    assert!(Journal::open(&path, SCOPE).is_ok());
}

#[test]
fn process_lock_blocks_another_process() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("traffic.db");
    let _journal = Journal::open(&path, SCOPE).unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "journal_process_helper", "--nocapture"])
        .env("SOO_JOURNAL_TEST_ACTION", "locked")
        .env("SOO_JOURNAL_TEST_PATH", &path)
        .output()
        .unwrap();
    assert!(output.status.success());
}

#[test]
fn committed_sending_survives_abrupt_process_exit_without_replay() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("traffic.db");
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "journal_process_helper", "--nocapture"])
        .env("SOO_JOURNAL_TEST_ACTION", "crash")
        .env("SOO_JOURNAL_TEST_PATH", &path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(73));
    let journal = Journal::open(&path, SCOPE).unwrap();
    assert!(journal.pending().unwrap().is_empty());
    assert_eq!(
        journal.summary().unwrap(),
        Summary {
            pending: 0,
            quarantined: 1
        }
    );
}

#[test]
fn journal_process_helper() {
    let Ok(action) = std::env::var("SOO_JOURNAL_TEST_ACTION") else {
        return;
    };
    let path = std::env::var_os("SOO_JOURNAL_TEST_PATH").unwrap();
    match action.as_str() {
        "locked" => assert!(matches!(
            Journal::open(std::path::Path::new(&path), SCOPE),
            Err(JournalError::Locked)
        )),
        "crash" => {
            let mut journal = Journal::open(std::path::Path::new(&path), SCOPE).unwrap();
            let id = journal.stage(&traffic()).unwrap();
            journal.mark_sending(id).unwrap();
            std::process::exit(73);
        }
        _ => panic!("unknown test action"),
    }
}

#[test]
fn acknowledged_batches_reuse_database_pages() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("traffic.db");
    let mut journal = Journal::open(&path, SCOPE).unwrap();
    for _ in 0..20 {
        let id = journal.stage(&traffic()).unwrap();
        journal.mark_sending(id).unwrap();
        journal.acknowledge(id).unwrap();
    }
    let initial = std::fs::metadata(&path).unwrap().len();
    for _ in 0..200 {
        let id = journal.stage(&traffic()).unwrap();
        journal.mark_sending(id).unwrap();
        journal.acknowledge(id).unwrap();
    }
    let final_size = std::fs::metadata(&path).unwrap().len();
    assert!(final_size <= initial + 4096);
    assert_eq!(
        journal.summary().unwrap(),
        Summary {
            pending: 0,
            quarantined: 0
        }
    );
}

#[test]
fn errors_have_only_fixed_categories() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("synthetic-private-path");
    std::fs::write(&path, b"not a sqlite database").unwrap();
    let error = match Journal::open(&path, SCOPE) {
        Err(e) => e,
        Ok(_) => panic!("expected storage error"),
    };
    assert_eq!(error.to_string(), "journal_storage");
    assert_eq!(format!("{error:?}"), "Storage");
}

#[test]
fn database_write_failure_rolls_back_the_entire_batch() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("traffic.db");
    let mut journal = Journal::open(&path, SCOPE).unwrap();
    let connection = Connection::open(&path).unwrap();
    connection.execute_batch("CREATE TRIGGER fail_second BEFORE INSERT ON traffic WHEN NEW.user_id=8 BEGIN SELECT RAISE(ABORT,'synthetic-write-failure'); END;").unwrap();
    drop(connection);
    assert_eq!(journal.stage(&traffic()), Err(JournalError::Storage));
    assert_eq!(journal.summary().unwrap().pending, 0);
    assert!(journal.pending().unwrap().is_empty());
    drop(journal);
    let connection = Connection::open(&path).unwrap();
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM traffic", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn missing_scope_or_unrecognized_database_is_never_adopted() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("traffic.db");
    let mut journal = Journal::open(&path, SCOPE).unwrap();
    journal.stage(&traffic()).unwrap();
    drop(journal);
    let connection = Connection::open(&path).unwrap();
    connection.execute("DELETE FROM identity", []).unwrap();
    drop(connection);
    assert!(matches!(
        Journal::open(&path, SCOPE),
        Err(JournalError::Scope)
    ));
    let unrelated = dir.path().join("unrelated.db");
    let connection = Connection::open(&unrelated).unwrap();
    connection
        .execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE unrelated (id INTEGER);")
        .unwrap();
    drop(connection);
    assert!(matches!(
        Journal::open(&unrelated, SCOPE),
        Err(JournalError::Storage)
    ));
    let connection = Connection::open(&unrelated).unwrap();
    assert_eq!(
        connection
            .query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0))
            .unwrap(),
        "wal"
    );
}

#[test]
fn quarantine_inflight_preserves_pending_and_holds_process_lock() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("traffic.db");
    let mut journal = Journal::open(&path, SCOPE).unwrap();
    let pending = journal.stage(&traffic()).unwrap();
    let sending = journal.stage(&traffic()).unwrap();
    journal.mark_sending(sending).unwrap();
    let quarantined = journal.stage(&traffic()).unwrap();
    journal.mark_sending(quarantined).unwrap();
    journal.quarantine(quarantined).unwrap();
    journal.quarantine_inflight().unwrap();
    assert!(matches!(
        Journal::open(&path, SCOPE),
        Err(JournalError::Locked)
    ));
    assert_eq!(
        journal.summary().unwrap(),
        Summary {
            pending: 1,
            quarantined: 2
        }
    );
    assert_eq!(journal.pending().unwrap()[0].id, pending);
    assert_eq!(journal.acknowledge(sending), Err(JournalError::State));
    // Idempotent cleanup leaves both preexisting states intact.
    journal.quarantine_inflight().unwrap();
    assert_eq!(
        journal.summary().unwrap(),
        Summary {
            pending: 1,
            quarantined: 2
        }
    );
    drop(journal);
    assert_eq!(
        Journal::open(&path, SCOPE).unwrap().summary().unwrap(),
        Summary {
            pending: 1,
            quarantined: 2
        }
    );
}

#[test]
fn nonempty_and_damaged_databases_are_rejected_without_creating_tables() {
    for sql in [
        "CREATE TABLE unrelated(id INTEGER)",
        "CREATE TABLE sqlite3_settings(id INTEGER)",
        "CREATE VIEW unrelated AS SELECT 1 AS id",
    ] {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("external.db");
        let c = Connection::open(&path).unwrap();
        c.execute_batch(sql).unwrap();
        drop(c);
        assert!(matches!(
            Journal::open(&path, SCOPE),
            Err(JournalError::Storage)
        ));
        let c = Connection::open(&path).unwrap();
        assert_eq!(
            c.query_row(
                "SELECT COUNT(*) FROM sqlite_schema WHERE name='identity'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("damaged.db");
    drop(Journal::open(&path, SCOPE).unwrap());
    let c = Connection::open(&path).unwrap();
    c.execute_batch("DROP TABLE traffic").unwrap();
    drop(c);
    assert!(matches!(
        Journal::open(&path, SCOPE),
        Err(JournalError::Storage)
    ));
    let c = Connection::open(&path).unwrap();
    assert_eq!(
        c.query_row(
            "SELECT COUNT(*) FROM sqlite_schema WHERE name='traffic'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}
