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
/// first runtime error. Every mutating statement is journaled as soon as it
/// succeeds, so the journal always matches committed state even when a later
/// statement in the same script fails. Statements written while an explicit
/// transaction is open are buffered by `Database` and only reach disk on
/// `COMMIT`; the `BEGIN` and `ROLLBACK` bracket records are written straight
/// through so the journal always shows a balanced transaction.
pub fn run_sql(db: &mut storage::Database, sql: &str) -> DbResult<Vec<QueryResult>> {
    let statements = parser::parse(sql)?;
    if statements.is_empty() {
        return Ok(vec![QueryResult::info("Empty query")]);
    }
    let texts = statement_texts(sql, statements.len());
    if texts.len() != statements.len() {
        // Defensive fallback: statement slicing disagreed with the parser, so
        // journal the script as a single unit once the whole run succeeds.
        let mut results = Vec::with_capacity(statements.len());
        let mut mutating = false;
        for stmt in &statements {
            mutating |= is_mutating(stmt);
            results.push(executor::execute(db, stmt)?);
        }
        if mutating {
            db.journal(sql)?;
        }
        return Ok(results);
    }

    let mut results = Vec::with_capacity(statements.len());
    for (index, stmt) in statements.iter().enumerate() {
        results.push(executor::execute(db, stmt)?);
        match stmt {
            // Transaction control records bracket the buffered group so replay
            // reproduces exactly the writes that committed. BEGIN and ROLLBACK
            // bypass the buffer: if they were buffered too, a rollback would
            // discard its own opening record and leave a stray ROLLBACK on disk.
            Statement::Begin => db.journal_control("BEGIN;")?,
            Statement::Commit => db.journal("COMMIT;")?,
            Statement::Rollback => db.journal_control("ROLLBACK;")?,
            _ if is_mutating(stmt) => db.journal(&texts[index])?,
            _ => {}
        }
    }
    Ok(results)
}

/// Splits a script into the exact source text of each statement, aligned with
/// the statements produced by the parser. Returns an empty vector when the
/// split cannot be aligned.
fn statement_texts(sql: &str, expected: usize) -> Vec<String> {
    let tokens = match lexer::tokenize(sql) {
        Ok(tokens) => tokens,
        Err(_) => return Vec::new(),
    };
    let mut out: Vec<String> = Vec::new();
    let mut start: Option<usize> = None;
    for token in &tokens {
        match &token.kind {
            ast::TokenKind::Eof => break,
            ast::TokenKind::Symbol(sym) if sym.as_str() == ";" => {
                if let Some(begin) = start.take() {
                    let end = (token.pos + 1).min(sql.len());
                    if let Some(text) = sql.get(begin..end) {
                        out.push(text.to_string());
                    }
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(token.pos);
                }
            }
        }
    }
    if let Some(begin) = start {
        if let Some(text) = sql.get(begin..) {
            out.push(text.to_string());
        }
    }
    if out.len() == expected {
        out
    } else {
        Vec::new()
    }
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
    // A journal that ends inside an open transaction (torn COMMIT) never
    // committed, so its tail is discarded instead of leaking into live use.
    if db.in_transaction() {
        db.rollback()?;
        // Close the bracket on disk as well: left open, every later
        // autocommit record would replay inside this dead transaction and be
        // rolled back at the next startup.
        db.journal("ROLLBACK;")?;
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

    #[test]
    fn torn_transaction_is_sealed_on_disk() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "datacian-torn-{}-{}.log",
            std::process::id(),
            nanos
        ));
        std::fs::write(
            &path,
            "CREATE TABLE t (id INTEGER);\nBEGIN;\nINSERT INTO t VALUES (1);\nINSERT INTO t VALUES (2);\n",
        )
        .expect("seed torn journal");
        {
            let db = open_database(&path).expect("reopen");
            assert!(db.has_table("t"));
            assert!(!db.in_transaction());
            assert_eq!(db.table("t").expect("table").rows.len(), 0);
        }
        {
            let mut db = open_database(&path).expect("reopen after seal");
            assert!(!db.in_transaction());
            run_sql(&mut db, "INSERT INTO t VALUES (3);").expect("autocommit insert");
        }
        let db = open_database(&path).expect("third open");
        assert_eq!(db.table("t").expect("table").rows.len(), 1);
        let _ = std::fs::remove_file(&path);
    }
}
