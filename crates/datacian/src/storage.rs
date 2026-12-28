//! In-memory table storage, append-only journal persistence, and transaction
//! snapshots for Datacian.
//!
//! The caller owns `&mut Database`; there is no internal locking, threading or
//! async runtime in this module.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::types::{DbError, DbResult, QueryResult, ResultKind};

pub use crate::types::{Column, Index, Table, TableSchema};

/// Cumulative engine counters exposed for status reporting and tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DbStats {
    pub rows_inserted: u64,
    pub rows_updated: u64,
    pub rows_deleted: u64,
    pub statements_executed: u64,
    pub journal_appends: u64,
}

/// A Datacian database: tables keyed by lowercase canonical name, an optional
/// journal file, and an optional transaction snapshot.
#[derive(Debug)]
pub struct Database {
    pub tables: BTreeMap<String, Table>,
    pub path: Option<PathBuf>,
    pub stats: DbStats,
    journal_enabled: bool,
    journal_file: Option<File>,
    recovery: Vec<String>,
    snapshot: Option<BTreeMap<String, Table>>,
    /// Records written while a transaction is open. Flushed to disk by `commit`,
    /// discarded by `rollback`.
    pending_journal: Vec<String>,
}

impl Default for Database {
    fn default() -> Self {
        Self::new()
    }
}

/// Returns `<path>.journal` by appending the suffix to the raw path.
pub fn journal_path(path: &Path) -> PathBuf {
    with_journal_suffix(path)
}

fn with_journal_suffix(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".journal");
    PathBuf::from(os)
}

fn normalize(name: &str) -> String {
    name.to_ascii_lowercase()
}

fn io_error(context: &str, path: &Path, err: std::io::Error) -> DbError {
    DbError::Io(format!("{} '{}': {}", context, path.display(), err))
}

/// Escapes a SQL script so it occupies exactly one journal line.
fn escape_record(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len() + 8);
    for ch in sql.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

/// Reverses `escape_record`.
fn unescape_record(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Decodes complete, newline-terminated journal records from raw file bytes.
/// Comment lines are skipped and an unterminated trailing line is ignored.
fn decode_journal(bytes: &[u8]) -> Vec<String> {
    let last_newline = match bytes.iter().rposition(|&b| b == b'\n') {
        Some(pos) => pos,
        None => return Vec::new(),
    };
    let complete = &bytes[..last_newline];
    let mut records = Vec::new();
    for raw_line in complete.split(|&b| b == b'\n') {
        let mut line = String::from_utf8_lossy(raw_line).into_owned();
        if line.ends_with('\r') {
            line.pop();
        }
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let script = unescape_record(&line);
        if !script.trim().is_empty() {
            records.push(script);
        }
    }
    records
}

impl Database {
    /// Creates an empty in-memory database with journaling unavailable.
    pub fn new() -> Self {
        Database {
            tables: BTreeMap::new(),
            path: None,
            stats: DbStats::default(),
            journal_enabled: true,
            journal_file: None,
            recovery: Vec::new(),
            snapshot: None,
            pending_journal: Vec::new(),
        }
    }

    /// Opens (creating if needed) a journal file, buffering its records for
    /// replay through `take_recovery_script`. Tables start empty.
    pub fn open(path: impl Into<PathBuf>) -> DbResult<Self> {
        let path_buf = path.into();
        if let Some(parent) = path_buf.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|err| io_error("cannot create directory for journal", parent, err))?;
            }
        }
        // Create the journal if it is missing so the read below never races.
        OpenOptions::new()
            .create(true)
            .write(true)
            .open(&path_buf)
            .map_err(|err| io_error("cannot open journal", &path_buf, err))?;
        let bytes = fs::read(&path_buf)
            .map_err(|err| io_error("cannot read journal", &path_buf, err))?;
        // A crash can leave a partial final record. It is undecodable, and a
        // later append would fuse with it into one corrupt line, so cut the
        // file back to the last complete record before opening for append.
        let keep = bytes
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |pos| pos + 1);
        if keep < bytes.len() {
            let repair = OpenOptions::new()
                .write(true)
                .open(&path_buf)
                .map_err(|err| io_error("cannot open journal for repair", &path_buf, err))?;
            repair
                .set_len(keep as u64)
                .map_err(|err| io_error("cannot truncate journal tail", &path_buf, err))?;
            repair
                .sync_data()
                .map_err(|err| io_error("cannot sync repaired journal", &path_buf, err))?;
        }
        let file = OpenOptions::new()
            .append(true)
            .open(&path_buf)
            .map_err(|err| io_error("cannot open journal", &path_buf, err))?;
        let recovery = decode_journal(&bytes);
        Ok(Database {
            tables: BTreeMap::new(),
            path: Some(path_buf),
            stats: DbStats::default(),
            journal_enabled: true,
            journal_file: Some(file),
            recovery,
            snapshot: None,
            pending_journal: Vec::new(),
        })
    }

    /// Resolves `path` to its conventional sidecar journal path.
    pub fn journal_path(path: impl AsRef<Path>) -> PathBuf {
        with_journal_suffix(path.as_ref())
    }

    pub fn set_journal_enabled(&mut self, enabled: bool) {
        self.journal_enabled = enabled;
    }

    /// Drains the buffered journal lines loaded by `open`.
    pub fn take_recovery_script(&mut self) -> Vec<String> {
        std::mem::take(&mut self.recovery)
    }

    /// Appends one escaped single-line record to the journal. No-op when
    /// journaling is disabled or the database is in-memory.
    ///
    /// Inside an explicit transaction the record is buffered and reaches disk
    /// only when `commit` runs, so `rollback` can never leave a statement on
    /// disk that memory no longer holds.
    pub fn journal(&mut self, sql: &str) -> DbResult<()> {
        if !self.journal_enabled {
            return Ok(());
        }
        if self.path.is_none() {
            return Ok(());
        }
        if self.in_transaction() {
            self.pending_journal.push(sql.to_string());
            return Ok(());
        }
        self.write_record(sql)
    }

    /// Appends a transaction-control record (`BEGIN;` / `ROLLBACK;`) that is
    /// never buffered. The bracket reaches disk immediately so the journal
    /// always shows a balanced transaction, even when a rollback discards the
    /// buffered statements in between.
    pub fn journal_control(&mut self, sql: &str) -> DbResult<()> {
        if !self.journal_enabled {
            return Ok(());
        }
        if self.path.is_none() {
            return Ok(());
        }
        self.write_record(sql)
    }

    /// Writes one escaped record straight to the journal file, bypassing any
    /// transaction buffering.
    fn write_record(&mut self, sql: &str) -> DbResult<()> {
        if !self.journal_enabled {
            return Ok(());
        }
        let path = match &self.path {
            Some(path) => path.clone(),
            None => return Ok(()),
        };
        let mut file = match self.journal_file.take() {
            Some(file) => file,
            None => OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .map_err(|err| io_error("cannot open journal", &path, err))?,
        };
        let mut record = escape_record(sql);
        record.push('\n');
        file.write_all(record.as_bytes())
            .map_err(|err| io_error("cannot append journal", &path, err))?;
        file.flush()
            .map_err(|err| io_error("cannot flush journal", &path, err))?;
        file.sync_data()
            .map_err(|err| io_error("cannot sync journal", &path, err))?;
        self.journal_file = Some(file);
        self.stats.journal_appends += 1;
        Ok(())
    }

    pub fn has_table(&self, name: &str) -> bool {
        self.tables.contains_key(&normalize(name))
    }

    pub fn table(&self, name: &str) -> DbResult<&Table> {
        let key = normalize(name);
        self.tables
            .get(&key)
            .ok_or_else(|| DbError::NotFound(format!("table '{}' does not exist", key)))
    }

    pub fn table_mut(&mut self, name: &str) -> DbResult<&mut Table> {
        let key = normalize(name);
        self.tables
            .get_mut(&key)
            .ok_or_else(|| DbError::NotFound(format!("table '{}' does not exist", key)))
    }

    /// Canonical table names in sorted order.
    pub fn table_names(&self) -> Vec<String> {
        self.tables.keys().cloned().collect()
    }

    /// Tables ordered by canonical schema name for schema introspection.
    pub fn tables_sorted(&self) -> Vec<&Table> {
        let mut tables: Vec<&Table> = self.tables.values().collect();
        tables.sort_by(|a, b| {
            a.schema
                .name
                .to_ascii_lowercase()
                .cmp(&b.schema.name.to_ascii_lowercase())
                .then_with(|| a.schema.name.cmp(&b.schema.name))
        });
        tables
    }

    pub fn create_table(&mut self, schema: TableSchema, if_not_exists: bool) -> DbResult<QueryResult> {
        let key = normalize(&schema.name);
        if self.tables.contains_key(&key) {
            if if_not_exists {
                return Ok(QueryResult::info(format!("Table '{}' already exists", key)));
            }
            return Err(DbError::Semantic(format!("table '{}' already exists", key)));
        }
        if schema.columns.is_empty() {
            return Err(DbError::Semantic(format!(
                "table '{}' must have at least one column",
                key
            )));
        }
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for column in &schema.columns {
            let col_key = normalize(&column.name);
            if col_key.is_empty() {
                return Err(DbError::Semantic(format!(
                    "table '{}' has a column with an empty name",
                    key
                )));
            }
            if !seen.insert(col_key) {
                return Err(DbError::Semantic(format!(
                    "duplicate column '{}' in table '{}'",
                    column.name, key
                )));
            }
        }
        let normalized = TableSchema {
            name: key.clone(),
            columns: schema.columns,
        };
        self.tables.insert(key.clone(), Table::new(normalized));
        Ok(QueryResult::affected(
            ResultKind::Ddl,
            0,
            format!("Table '{}' created", key),
        ))
    }

    pub fn drop_table(&mut self, name: &str, if_exists: bool) -> DbResult<QueryResult> {
        let key = normalize(name);
        if self.tables.remove(&key).is_some() {
            return Ok(QueryResult::affected(
                ResultKind::Ddl,
                0,
                format!("Table '{}' dropped", key),
            ));
        }
        if if_exists {
            Ok(QueryResult::info(format!(
                "Table '{}' does not exist",
                key
            )))
        } else {
            Err(DbError::NotFound(format!(
                "table '{}' does not exist",
                key
            )))
        }
    }

    pub fn truncate_table(&mut self, name: &str) -> DbResult<QueryResult> {
        let key = normalize(name);
        let table = self.table_mut(&key)?;
        let removed = table.rows.len();
        table.rows.clear();
        Ok(QueryResult::affected(
            ResultKind::Ddl,
            removed,
            format!("Table '{}' truncated", key),
        ))
    }

    pub fn create_index(
        &mut self,
        name: &str,
        table: &str,
        column: &str,
        unique: bool,
    ) -> DbResult<QueryResult> {
        let index_key = normalize(name);
        if index_key.is_empty() {
            return Err(DbError::Semantic("index name cannot be empty".to_string()));
        }
        if self.find_index(&index_key).is_some() {
            return Err(DbError::Semantic(format!(
                "index '{}' already exists",
                index_key
            )));
        }
        let table_key = normalize(table);
        let column_name = {
            let target = self.table(&table_key)?;
            let found = target.schema.column(column).ok_or_else(|| {
                DbError::Semantic(format!(
                    "column '{}' does not exist in table '{}'",
                    column, table_key
                ))
            })?;
            found.name.clone()
        };
        let index = Index {
            name: index_key.clone(),
            table: table_key.clone(),
            column: column_name.clone(),
            unique,
        };
        let target = self.table_mut(&table_key)?;
        target.indexes.insert(index_key.clone(), index);
        Ok(QueryResult::affected(
            ResultKind::Ddl,
            0,
            format!(
                "Index '{}' created on table '{}' column '{}'",
                index_key, table_key, column_name
            ),
        ))
    }

    pub fn drop_index(&mut self, name: &str, if_exists: bool) -> DbResult<QueryResult> {
        let index_key = normalize(name);
        let mut found_name: Option<String> = None;
        for table in self.tables.values_mut() {
            let matching_key = table
                .indexes
                .keys()
                .find(|key| key.to_ascii_lowercase() == index_key)
                .cloned();
            if let Some(key) = matching_key {
                if let Some(index) = table.indexes.remove(&key) {
                    found_name = Some(index.name);
                }
                break;
            }
        }
        if let Some(actual) = found_name {
            return Ok(QueryResult::affected(
                ResultKind::Ddl,
                0,
                format!("Index '{}' dropped", actual),
            ));
        }
        if if_exists {
            Ok(QueryResult::info(format!(
                "Index '{}' does not exist",
                index_key
            )))
        } else {
            Err(DbError::NotFound(format!(
                "index '{}' does not exist",
                index_key
            )))
        }
    }

    pub fn find_index(&self, name: &str) -> Option<Index> {
        let index_key = normalize(name);
        for table in self.tables.values() {
            if let Some(index) = table.indexes.get(&index_key) {
                return Some(index.clone());
            }
            for index in table.indexes.values() {
                if index.name.to_ascii_lowercase() == index_key {
                    return Some(index.clone());
                }
            }
        }
        None
    }

    pub fn begin(&mut self) -> DbResult<()> {
        if self.snapshot.is_some() {
            return Err(DbError::Semantic(
                "a transaction is already active".to_string(),
            ));
        }
        self.snapshot = Some(self.tables.clone());
        Ok(())
    }

    pub fn commit(&mut self) -> DbResult<()> {
        if self.snapshot.is_none() {
            return Err(DbError::Semantic("no active transaction".to_string()));
        }
        let pending = std::mem::take(&mut self.pending_journal);
        for (idx, record) in pending.iter().enumerate() {
            if let Err(err) = self.write_record(record) {
                // Keep the snapshot and the unwritten tail: the transaction
                // stays open, so a retry flushes the same bracket instead of
                // flushing these records inside a later transaction.
                self.pending_journal = pending[idx..].to_vec();
                return Err(err);
            }
        }
        self.snapshot = None;
        Ok(())
    }

    pub fn rollback(&mut self) -> DbResult<()> {
        match self.snapshot.take() {
            Some(snapshot) => {
                self.tables = snapshot;
                // Anything journaled during the transaction is discarded with it.
                self.pending_journal.clear();
                Ok(())
            }
            None => Err(DbError::Semantic("no active transaction".to_string())),
        }
    }

    pub fn in_transaction(&self) -> bool {
        self.snapshot.is_some()
    }

    pub fn stats(&self) -> DbStats {
        self.stats
    }

    pub fn stats_mut(&mut self) -> &mut DbStats {
        &mut self.stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Column, DataType};
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!(
                "datacian_storage_{}_{}_{}",
                std::process::id(),
                tag,
                n
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            TempDir { path }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.path.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn column(name: &str, data_type: DataType) -> Column {
        Column {
            name: name.to_string(),
            data_type,
            nullable: true,
            primary_key: false,
            unique: false,
            default: None,
        }
    }

    fn schema(name: &str, columns: &[(&str, DataType)]) -> TableSchema {
        TableSchema {
            name: name.to_string(),
            columns: columns
                .iter()
                .map(|(col, ty)| column(col, ty.clone()))
                .collect(),
        }
    }

    #[test]
    fn new_database_is_empty_and_in_memory() {
        let db = Database::new();
        assert!(db.path.is_none());
        assert!(db.tables.is_empty());
        assert!(db.table_names().is_empty());
        assert!(!db.in_transaction());
        assert_eq!(db.stats(), DbStats::default());
    }

    #[test]
    fn create_table_normalizes_name_and_columns() {
        let mut db = Database::new();
        let res = db
            .create_table(schema("Users", &[("Id", DataType::Integer)]), false)
            .expect("create");
        assert_eq!(res.kind, ResultKind::Ddl);
        assert!(res.message.contains("users"));
        assert!(db.has_table("USERS"));
        assert_eq!(db.table_names(), vec!["users".to_string()]);
        let table = db.table("USERS").expect("table");
        assert_eq!(table.schema.name, "users");
        assert!(table.schema.column("ID").is_some());
    }

    #[test]
    fn duplicate_table_is_rejected_unless_if_not_exists() {
        let mut db = Database::new();
        db.create_table(schema("t", &[("id", DataType::Integer)]), false)
            .expect("create");
        let err = db
            .create_table(schema("T", &[("id", DataType::Integer)]), false)
            .expect_err("duplicate");
        assert!(matches!(err, DbError::Semantic(_)));
        let res = db
            .create_table(schema("t", &[("id", DataType::Integer)]), true)
            .expect("if not exists");
        assert_eq!(res.kind, ResultKind::Info);
        assert_eq!(res.rows_affected, 0);
    }

    #[test]
    fn create_table_rejects_empty_and_duplicate_columns() {
        let mut db = Database::new();
        let empty = db
            .create_table(schema("empty", &[]), false)
            .expect_err("empty");
        assert!(matches!(empty, DbError::Semantic(_)));
        let dup = db
            .create_table(
                schema("dup", &[("id", DataType::Integer), ("ID", DataType::Text)]),
                false,
            )
            .expect_err("duplicate columns");
        assert!(matches!(dup, DbError::Semantic(_)));
        assert!(!db.has_table("empty"));
        assert!(!db.has_table("dup"));
    }

    #[test]
    fn drop_table_removes_and_if_exists_is_lenient() {
        let mut db = Database::new();
        db.create_table(schema("t", &[("id", DataType::Integer)]), false)
            .expect("create");
        let res = db.drop_table("T", false).expect("drop");
        assert_eq!(res.kind, ResultKind::Ddl);
        assert!(!db.has_table("t"));
        let err = db.drop_table("t", false).expect_err("missing");
        assert!(matches!(err, DbError::NotFound(_)));
        let res = db.drop_table("t", true).expect("lenient");
        assert_eq!(res.kind, ResultKind::Info);
    }

    #[test]
    fn truncate_table_clears_rows() {
        let mut db = Database::new();
        db.create_table(schema("t", &[("id", DataType::Integer)]), false)
            .expect("create");
        {
            let table = db.table_mut("t").expect("table");
            table.rows.push(vec![crate::types::Value::Integer(1)]);
            table.rows.push(vec![crate::types::Value::Integer(2)]);
        }
        let res = db.truncate_table("T").expect("truncate");
        assert_eq!(res.kind, ResultKind::Ddl);
        assert_eq!(res.rows_affected, 2);
        assert_eq!(db.table("t").expect("table").row_count(), 0);
        let err = db.truncate_table("missing").expect_err("missing");
        assert!(matches!(err, DbError::NotFound(_)));
    }

    #[test]
    fn case_insensitive_lookup_and_missing_errors() {
        let mut db = Database::new();
        db.create_table(schema("MiXeD", &[("id", DataType::Integer)]), false)
            .expect("create");
        assert!(db.has_table("mixed"));
        assert!(db.table("MIXED").is_ok());
        assert!(db.table_mut("mIxEd").is_ok());
        let err = db.table("nope").expect_err("missing");
        assert!(matches!(err, DbError::NotFound(_)));
        let err = db.table_mut("nope").expect_err("missing");
        assert!(matches!(err, DbError::NotFound(_)));
    }

    #[test]
    fn tables_are_sorted_by_name() {
        let mut db = Database::new();
        db.create_table(schema("zebra", &[("id", DataType::Integer)]), false)
            .expect("z");
        db.create_table(schema("alpha", &[("id", DataType::Integer)]), false)
            .expect("a");
        db.create_table(schema("Mid", &[("id", DataType::Integer)]), false)
            .expect("m");
        assert_eq!(
            db.table_names(),
            vec!["alpha".to_string(), "mid".to_string(), "zebra".to_string()]
        );
        let sorted: Vec<String> = db
            .tables_sorted()
            .iter()
            .map(|table| table.schema.name.clone())
            .collect();
        assert_eq!(sorted, vec!["alpha", "mid", "zebra"]);
    }

    #[test]
    fn index_create_find_and_drop() {
        let mut db = Database::new();
        db.create_table(schema("users", &[("id", DataType::Integer), ("name", DataType::Text)]), false)
            .expect("create");
        let res = db
            .create_index("IDX_Users_Name", "USERS", "NAME", true)
            .expect("index");
        assert_eq!(res.kind, ResultKind::Ddl);
        let index = db.find_index("idx_users_name").expect("found");
        assert_eq!(index.name, "idx_users_name");
        assert_eq!(index.table, "users");
        assert_eq!(index.column, "name");
        assert!(index.unique);
        assert!(db.find_index("IDX_USERS_NAME").is_some());
        let res = db.drop_index("IDX_USERS_NAME", false).expect("drop");
        assert_eq!(res.kind, ResultKind::Ddl);
        assert!(db.find_index("idx_users_name").is_none());
    }

    #[test]
    fn index_rejects_duplicates_and_missing_targets() {
        let mut db = Database::new();
        db.create_table(schema("users", &[("id", DataType::Integer)]), false)
            .expect("create");
        db.create_index("idx_id", "users", "id", false)
            .expect("index");
        let err = db
            .create_index("IDX_ID", "users", "id", false)
            .expect_err("duplicate");
        assert!(matches!(err, DbError::Semantic(_)));
        let err = db
            .create_index("idx_other", "missing", "id", false)
            .expect_err("missing table");
        assert!(matches!(err, DbError::NotFound(_)));
        let err = db
            .create_index("idx_bad_col", "users", "nope", false)
            .expect_err("missing column");
        assert!(matches!(err, DbError::Semantic(_)));
    }

    #[test]
    fn drop_index_missing_and_if_exists() {
        let mut db = Database::new();
        let err = db.drop_index("idx_nope", false).expect_err("missing");
        assert!(matches!(err, DbError::NotFound(_)));
        let res = db.drop_index("idx_nope", true).expect("lenient");
        assert_eq!(res.kind, ResultKind::Info);
    }

    #[test]
    fn rollback_restores_rows_and_ddl() {
        let mut db = Database::new();
        db.create_table(schema("t", &[("id", DataType::Integer)]), false)
            .expect("create");
        db.table_mut("t")
            .expect("table")
            .rows
            .push(vec![crate::types::Value::Integer(1)]);
        db.begin().expect("begin");
        assert!(db.in_transaction());
        db.table_mut("t")
            .expect("table")
            .rows
            .push(vec![crate::types::Value::Integer(2)]);
        db.create_table(schema("scratch", &[("id", DataType::Integer)]), false)
            .expect("create scratch");
        db.drop_table("t", false).expect("drop t");
        db.rollback().expect("rollback");
        assert!(!db.in_transaction());
        assert!(db.has_table("t"));
        assert!(!db.has_table("scratch"));
        let table = db.table("t").expect("table");
        assert_eq!(table.row_count(), 1);
        assert_eq!(table.rows[0], vec![crate::types::Value::Integer(1)]);
    }

    #[test]
    fn commit_keeps_changes_and_clears_snapshot() {
        let mut db = Database::new();
        db.create_table(schema("t", &[("id", DataType::Integer)]), false)
            .expect("create");
        db.begin().expect("begin");
        db.table_mut("t")
            .expect("table")
            .rows
            .push(vec![crate::types::Value::Integer(7)]);
        db.commit().expect("commit");
        assert!(!db.in_transaction());
        assert_eq!(db.table("t").expect("table").row_count(), 1);
    }

    #[test]
    fn nested_begin_and_inactive_transaction_errors() {
        let mut db = Database::new();
        let err = db.commit().expect_err("no transaction");
        assert!(matches!(err, DbError::Semantic(_)));
        let err = db.rollback().expect_err("no transaction");
        assert!(matches!(err, DbError::Semantic(_)));
        db.begin().expect("begin");
        let err = db.begin().expect_err("nested begin");
        assert!(matches!(err, DbError::Semantic(_)));
        db.rollback().expect("rollback");
        assert!(!db.in_transaction());
    }

    #[test]
    fn journal_path_suffix_helper() {
        let dir = TempDir::new("path");
        let base = dir.path("data.db");
        assert_eq!(Database::journal_path(&base), dir.path("data.db.journal"));
        assert_eq!(journal_path(&base), dir.path("data.db.journal"));
    }

    #[test]
    fn open_creates_parent_directories_and_file() {
        let dir = TempDir::new("nested");
        let path = dir.path("a/b/c/datacian.log");
        let mut db = Database::open(&path).expect("open");
        assert!(path.exists());
        db.journal("CREATE TABLE t (id INTEGER);").expect("journal");
        let raw = fs::read_to_string(&path).expect("read");
        assert_eq!(raw, "CREATE TABLE t (id INTEGER);\n");
    }

    #[test]
    fn journal_append_reopen_and_take_recovery() {
        let dir = TempDir::new("recovery");
        let path = dir.path("datacian.log");
        {
            let mut db = Database::open(&path).expect("open");
            db.journal("CREATE TABLE t (id INTEGER);").expect("append 1");
            db.journal("INSERT INTO t VALUES (1);").expect("append 2");
            assert_eq!(db.stats().journal_appends, 2);
        }
        let mut db = Database::open(&path).expect("reopen");
        let lines = db.take_recovery_script();
        assert_eq!(
            lines,
            vec![
                "CREATE TABLE t (id INTEGER);".to_string(),
                "INSERT INTO t VALUES (1);".to_string()
            ]
        );
        assert!(db.take_recovery_script().is_empty());
        assert!(db.tables.is_empty(), "open must not apply recovery automatically");
    }

    #[test]
    fn journal_escapes_multiline_scripts_on_one_line() {
        let dir = TempDir::new("escape");
        let path = dir.path("datacian.log");
        let script = "CREATE TABLE notes (id INTEGER, body TEXT);\nINSERT INTO notes VALUES (1, 'a\\b');";
        {
            let mut db = Database::open(&path).expect("open");
            db.journal(script).expect("append");
        }
        let raw = fs::read_to_string(&path).expect("read");
        assert_eq!(raw.lines().count(), 1);
        assert!(raw.ends_with('\n'));
        assert!(raw.contains("\\n"));
        let mut db = Database::open(&path).expect("reopen");
        let lines = db.take_recovery_script();
        assert_eq!(lines, vec![script.to_string()]);
    }

    #[test]
    fn journal_skips_comments_and_ignores_torn_trailing_line() {
        let dir = TempDir::new("torn");
        let path = dir.path("manual.log");
        let contents = "# comment line\n# another\nCREATE TABLE t (id INTEGER);\nINSERT INTO t VALUES (2";
        fs::write(&path, contents).expect("write manual journal");
        let mut db = Database::open(&path).expect("open");
        let lines = db.take_recovery_script();
        assert_eq!(lines, vec!["CREATE TABLE t (id INTEGER);".to_string()]);
    }

    #[test]
    fn torn_tail_is_truncated_before_the_next_append() {
        let dir = TempDir::new("torn-repair");
        let path = dir.path("manual.log");
        fs::write(
            &path,
            "# note\nCREATE TABLE t (id INTEGER);\nINSERT INTO t VALUES (1",
        )
        .expect("write manual journal");
        {
            let mut db = Database::open(&path).expect("open");
            assert_eq!(
                db.take_recovery_script(),
                vec!["CREATE TABLE t (id INTEGER);".to_string()]
            );
            db.journal("INSERT INTO t VALUES (2);").expect("append after repair");
        }
        let raw = fs::read_to_string(&path).expect("read");
        assert_eq!(
            raw,
            "# note\nCREATE TABLE t (id INTEGER);\nINSERT INTO t VALUES (2);\n"
        );
        let mut db = Database::open(&path).expect("reopen");
        assert_eq!(
            db.take_recovery_script(),
            vec![
                "CREATE TABLE t (id INTEGER);".to_string(),
                "INSERT INTO t VALUES (2);".to_string()
            ]
        );
    }

    #[test]
    fn journal_disabled_and_in_memory_are_noops() {
        let dir = TempDir::new("noop");
        let path = dir.path("datacian.log");
        let mut memory = Database::new();
        memory.journal("CREATE TABLE t (id INTEGER);").expect("noop");
        assert_eq!(memory.stats().journal_appends, 0);

        let mut db = Database::open(&path).expect("open");
        db.set_journal_enabled(false);
        db.journal("CREATE TABLE hidden (id INTEGER);").expect("disabled");
        assert_eq!(db.stats().journal_appends, 0);
        let raw = fs::read_to_string(&path).expect("read");
        assert!(raw.is_empty());
        db.set_journal_enabled(true);
        db.journal("CREATE TABLE visible (id INTEGER);").expect("enabled");
        let raw = fs::read_to_string(&path).expect("read");
        assert_eq!(raw, "CREATE TABLE visible (id INTEGER);\n");
    }

    #[test]
    fn stats_counters_track_journal_and_manual_mutations() {
        let dir = TempDir::new("stats");
        let path = dir.path("datacian.log");
        let mut db = Database::open(&path).expect("open");
        db.journal("CREATE TABLE t (id INTEGER);").expect("journal");
        db.stats_mut().rows_inserted += 3;
        db.stats_mut().rows_updated += 2;
        db.stats_mut().rows_deleted += 1;
        db.stats_mut().statements_executed += 5;
        let stats = db.stats();
        assert_eq!(stats.rows_inserted, 3);
        assert_eq!(stats.rows_updated, 2);
        assert_eq!(stats.rows_deleted, 1);
        assert_eq!(stats.statements_executed, 5);
        assert_eq!(stats.journal_appends, 1);
    }
}
