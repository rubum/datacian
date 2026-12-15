//! Datacian: an embeddable Rust database engine speaking Datacql.
//!
//! Crate layout (frozen, see CONTRACTS.md):
//!   types   - values, schemas, errors, JSON encoding
//!   ast     - tokens and SQL AST
//!   lexer   - tokenizer
//!   parser  - recursive-descent parser
//!   functions - scalar and aggregate built-ins
//!   storage - tables, journal persistence, transaction snapshots
//!   executor - statement evaluation
//!   server  - std-only HTTP API + static file server

pub mod ast;
pub mod executor;
pub mod functions;
pub mod lexer;
pub mod parser;
pub mod server;
pub mod storage;
pub mod types;

use std::path::PathBuf;

pub use ast::{Expr, Statement};
pub use types::{DataType, DbError, DbResult, QueryResult, ResultKind, Value};

/// Engine version reported by `/api/health` and the CLI banner.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// True when the statement changes durable state and must reach the journal.
pub fn is_mutating(stmt: &Statement) -> bool {
    match stmt {
        Statement::Select(_)
        | Statement::ShowTables
        | Statement::Describe { .. }
        | Statement::ShowFunctions
        | Statement::Explain(_) => false,
        // BEGIN / COMMIT / ROLLBACK are transaction control: they never journal themselves.
        Statement::Begin | Statement::Commit | Statement::Rollback => false,
        Statement::Insert(_) => true,
        Statement::Update(_) => true,
        Statement::Delete(_) => true,
        Statement::CreateTable(_) => true,
        Statement::DropTable { .. } => true,
        Statement::Truncate { .. } => true,
        Statement::CreateIndex { .. } => true,
        Statement::DropIndex { .. } => true,
    }
}

/// Parses and executes a (possibly multi-statement) Datacql script.
///
/// All statements must parse before any of them run, and execution stops at the
/// first runtime error. A successful script containing at least one mutating
/// statement is appended to the journal as a single replayed unit.
pub fn run_sql(db: &mut storage::Database, sql: &str) -> DbResult<Vec<QueryResult>> {
    let statements = parser::parse(sql)?;
    if statements.is_empty() {
        return Ok(vec![QueryResult::info("Empty query")]);
    }
    let mut results = Vec::with_capacity(statements.len());
    let mut mutating = false;
    for stmt in &statements {
        if is_mutating(stmt) {
            mutating = true;
        }
        results.push(executor::execute(db, stmt)?);
    }
    if mutating {
        db.journal(sql)?;
    }
    Ok(results)
}

/// Opens (or creates) a journal-backed database and replays the journal.
pub fn open_database(path: impl Into<PathBuf>) -> DbResult<storage::Database> {
    let mut db = storage::Database::open(path)?;
    let recovery = db.take_recovery_script();
    if !recovery.is_empty() {
        db.set_journal_enabled(false);
        for line in &recovery {
            run_sql(&mut db, line)?;
        }
        db.set_journal_enabled(true);
    }
    Ok(db)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_sql_executes_multiple_statements() {
        let mut db = storage::Database::new();
        let out = run_sql(
            &mut db,
            "CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT); INSERT INTO t (id, name) VALUES (1, 'a'); SELECT name FROM t;",
        )
        .expect("script runs");
        assert_eq!(out.len(), 3);
        assert_eq!(out[2].rows.len(), 1);
    }

    #[test]
    fn is_mutating_classifies_statements() {
        assert!(is_mutating(&Statement::Begin) == false);
        assert!(is_mutating(&Statement::ShowTables) == false);
        assert!(is_mutating(&Statement::Truncate { table: "t".into() }));
    }
}
