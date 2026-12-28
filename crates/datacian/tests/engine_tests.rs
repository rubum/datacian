//! End-to-end tests over the public engine surface: parse, execute, persist.
//!
//! These exercise the same paths `datashell` and the HTTP server use, so a
//! regression in the parser, the executor, the storage journal or the
//! transaction boundary shows up here before it reaches a client.

use std::path::PathBuf;

use datacian::storage::Database;
use datacian::{open_database, run_sql, DbError, Value};

fn scratch_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "datacian-engine-{}-{}-{}.log",
        tag,
        std::process::id(),
        nanos
    ))
}

fn seeded() -> Database {
    let mut db = Database::new();
    run_sql(
        &mut db,
        "CREATE TABLE species (id INTEGER PRIMARY KEY, name TEXT NOT NULL, size_cm FLOAT);
         CREATE TABLE catches (id INTEGER PRIMARY KEY, species_id INTEGER NOT NULL, weight_kg FLOAT NOT NULL);
         INSERT INTO species (id, name, size_cm) VALUES (1, 'lobster', 45), (2, 'crab', 62), (3, 'sole', 33);
         INSERT INTO catches (id, species_id, weight_kg) VALUES (1, 1, 12.5), (2, 1, 7.5), (3, 2, 20.0);",
    )
    .expect("seed script runs");
    db
}

fn count_rows(db: &mut Database, table: &str) -> i64 {
    let out = run_sql(db, &format!("SELECT COUNT(*) AS n FROM {};", table)).expect("count runs");
    match out[0].rows[0][0] {
        Value::Integer(n) => n,
        ref other => panic!("expected an integer count, got {:?}", other),
    }
}

#[test]
fn select_projects_orders_and_limits() {
    let mut db = seeded();
    let out = run_sql(
        &mut db,
        "SELECT name FROM species ORDER BY size_cm DESC LIMIT 2;",
    )
    .expect("query runs");
    assert_eq!(
        out[0].rows,
        vec![
            vec![Value::Text("crab".to_string())],
            vec![Value::Text("lobster".to_string())],
        ]
    );
}

#[test]
fn group_by_with_having_and_aggregates() {
    let mut db = seeded();
    let out = run_sql(
        &mut db,
        "SELECT species_id, COUNT(*) AS n, SUM(weight_kg) AS total
         FROM catches
         GROUP BY species_id
         HAVING COUNT(*) >= 2
         ORDER BY species_id;",
    )
    .expect("grouped query runs");
    assert_eq!(out[0].rows.len(), 1);
    assert_eq!(out[0].rows[0][0], Value::Integer(1));
    assert_eq!(out[0].rows[0][1], Value::Integer(2));
    assert_eq!(out[0].rows[0][2], Value::Float(20.0));
}

#[test]
fn join_matches_rows_across_tables() {
    let mut db = seeded();
    let out = run_sql(
        &mut db,
        "SELECT c.id, s.name FROM catches c JOIN species s ON c.species_id = s.id ORDER BY c.id;",
    )
    .expect("join runs");
    assert_eq!(out[0].rows.len(), 3);
    assert_eq!(out[0].rows[0][1], Value::Text("lobster".to_string()));
    assert_eq!(out[0].rows[2][1], Value::Text("crab".to_string()));
}

#[test]
fn left_join_keeps_species_without_catches() {
    let mut db = seeded();
    let out = run_sql(
        &mut db,
        "SELECT s.name, COUNT(c.id) AS n
         FROM species s
         LEFT JOIN catches c ON c.species_id = s.id
         GROUP BY s.name
         ORDER BY s.name;",
    )
    .expect("left join runs");
    assert_eq!(out[0].rows.len(), 3);
    let sole = out[0]
        .rows
        .iter()
        .find(|row| row[0] == Value::Text("sole".to_string()))
        .expect("sole is present");
    assert_eq!(sole[1], Value::Integer(0));
    let lobster = out[0]
        .rows
        .iter()
        .find(|row| row[0] == Value::Text("lobster".to_string()))
        .expect("lobster is present");
    assert_eq!(lobster[1], Value::Integer(2));
}

#[test]
fn where_clause_filters_with_predicates() {
    let mut db = seeded();
    let out = run_sql(
        &mut db,
        "SELECT name FROM species WHERE size_cm BETWEEN 30 AND 60 AND name LIKE '%o%' ORDER BY name;",
    )
    .expect("filtered query runs");
    assert_eq!(
        out[0].rows,
        vec![
            vec![Value::Text("lobster".to_string())],
            vec![Value::Text("sole".to_string())],
        ]
    );
}

#[test]
fn rollback_discards_rows_and_ddl() {
    let mut db = seeded();
    run_sql(
        &mut db,
        "BEGIN; INSERT INTO species (id, name) VALUES (4, 'temp'); CREATE TABLE scratch (id INTEGER); ROLLBACK;",
    )
    .expect("transaction runs");
    assert_eq!(count_rows(&mut db, "species"), 3);
    let err = run_sql(&mut db, "SELECT * FROM scratch;").expect_err("scratch is gone");
    assert!(matches!(err, DbError::NotFound(_)), "got {:?}", err);
}

#[test]
fn commit_makes_rows_visible_after_the_bracket_closes() {
    let mut db = seeded();
    run_sql(
        &mut db,
        "BEGIN; INSERT INTO species (id, name) VALUES (4, 'temp'); COMMIT;",
    )
    .expect("transaction runs");
    assert_eq!(count_rows(&mut db, "species"), 4);
}

#[test]
fn constraint_violations_are_reported_not_swallowed() {
    let mut db = seeded();
    let duplicate = run_sql(&mut db, "INSERT INTO species (id, name) VALUES (1, 'clash');")
        .expect_err("primary key duplicate is rejected");
    assert!(matches!(duplicate, DbError::Constraint(_)), "got {:?}", duplicate);

    let missing = run_sql(&mut db, "INSERT INTO species (id) VALUES (9);")
        .expect_err("NOT NULL without a value is rejected");
    assert!(matches!(missing, DbError::Constraint(_)), "got {:?}", missing);

    assert_eq!(count_rows(&mut db, "species"), 3);
}

#[test]
fn update_and_delete_report_rows_affected() {
    let mut db = seeded();
    let out = run_sql(
        &mut db,
        "UPDATE species SET size_cm = 50 WHERE name = 'lobster'; DELETE FROM catches WHERE id = 2;",
    )
    .expect("mutations run");
    assert_eq!(out[0].rows_affected, 1);
    assert_eq!(out[1].rows_affected, 1);
    assert_eq!(count_rows(&mut db, "catches"), 2);

    let sizes = run_sql(&mut db, "SELECT size_cm FROM species WHERE id = 1;").expect("select runs");
    assert_eq!(sizes[0].rows[0][0], Value::Float(50.0));
}

#[test]
fn a_parse_error_prevents_any_statement_from_running() {
    let mut db = seeded();
    let err = run_sql(
        &mut db,
        "INSERT INTO species (id, name) VALUES (10, 'ok'); SELECT * FROM;",
    )
    .expect_err("the script does not parse");
    assert!(matches!(err, DbError::Parse(_)), "got {:?}", err);
    assert_eq!(count_rows(&mut db, "species"), 3);
}

#[test]
fn explain_returns_plan_lines_without_mutating() {
    let mut db = seeded();
    let out = run_sql(&mut db, "EXPLAIN SELECT * FROM species;").expect("explain runs");
    assert!(!out[0].plan.is_empty(), "explain produced no plan lines");
    assert_eq!(count_rows(&mut db, "species"), 3);
}

#[test]
fn introspection_statements_describe_the_catalogue() {
    let mut db = seeded();
    let tables = run_sql(&mut db, "SHOW TABLES;").expect("show tables runs");
    assert_eq!(tables[0].rows.len(), 2);

    let described = run_sql(&mut db, "DESCRIBE species;").expect("describe runs");
    assert_eq!(described[0].rows.len(), 3);
    assert_eq!(described[0].rows[0][0], Value::Text("id".to_string()));

    let functions = run_sql(&mut db, "SHOW FUNCTIONS;").expect("show functions runs");
    assert!(functions[0].rows.len() > 10, "function catalogue looks empty");
}

#[test]
fn journal_round_trips_committed_state_across_reopen() {
    let path = scratch_path("reopen");
    {
        let mut db = open_database(&path).expect("create database");
        run_sql(
            &mut db,
            "CREATE TABLE t (id INTEGER PRIMARY KEY, label TEXT);
             INSERT INTO t (id, label) VALUES (1, 'a'), (2, 'b');",
        )
        .expect("writes succeed");
    }
    {
        let mut db = open_database(&path).expect("reopen database");
        assert_eq!(count_rows(&mut db, "t"), 2);
        run_sql(&mut db, "DELETE FROM t WHERE id = 2;").expect("delete succeeds");
    }
    {
        let mut db = open_database(&path).expect("third open");
        assert_eq!(count_rows(&mut db, "t"), 1);
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn uncommitted_transaction_is_discarded_when_the_journal_is_replayed() {
    let path = scratch_path("torn");
    {
        let mut db = open_database(&path).expect("create database");
        run_sql(
            &mut db,
            "CREATE TABLE t (id INTEGER PRIMARY KEY); BEGIN; INSERT INTO t (id) VALUES (1);",
        )
        .expect("uncommitted writes succeed in memory");
        // Simulate a crash: dropping the handle without COMMIT leaves the
        // journal ending inside the transaction.
    }
    {
        let mut db = open_database(&path).expect("reopen after torn commit");
        assert_eq!(count_rows(&mut db, "t"), 0);
        run_sql(&mut db, "INSERT INTO t (id) VALUES (2);").expect("autocommit after recovery");
    }
    {
        let mut db = open_database(&path).expect("third open");
        assert_eq!(count_rows(&mut db, "t"), 1);
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn quoted_identifiers_round_trip_through_the_executor() {
    let mut db = Database::new();
    run_sql(
        &mut db,
        "CREATE TABLE \"order\" (\"select\" INTEGER PRIMARY KEY, note TEXT); INSERT INTO \"order\" (\"select\", note) VALUES (1, 'first');",
    )
    .expect("quoted identifiers work");
    let out = run_sql(&mut db, "SELECT note FROM \"order\" WHERE \"select\" = 1;").expect("query runs");
    assert_eq!(out[0].rows, vec![vec![Value::Text("first".to_string())]]);
}
