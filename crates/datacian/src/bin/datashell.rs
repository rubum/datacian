//! `datashell`: interactive REPL, script runner and server launcher for Datacian.
//!
//! Owned by pod D07. Pure std, no `unsafe`, and no `unwrap()` / `expect()` /
//! `panic!()` on user-reachable paths.

use std::env;
use std::fs;
use std::io::{self, BufRead, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use datacian::server::{serve, ServerConfig};
use datacian::storage::Database;
use datacian::types::{Column, DbError, QueryResult, ResultKind, Row, Table, Value};
use datacian::{open_database, run_sql, VERSION};

const APP_NAME: &str = "datashell";
const DEFAULT_SERVE_ADDR: &str = "127.0.0.1:8787";
const MAX_COL_WIDTH: usize = 36;
const PRIMARY_PROMPT: &str = "datashell> ";
const CONTINUATION_PROMPT: &str = "    ...> ";

// ---------------------------------------------------------------------------
// ANSI styling (only enabled when stdout is TTY-ish or explicitly opted in)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Style {
    enabled: bool,
}

impl Style {
    fn paint(self, code: &str, text: &str) -> String {
        if self.enabled {
            format!("\x1b[{}m{}\x1b[0m", code, text)
        } else {
            text.to_string()
        }
    }

    fn dim(self, text: &str) -> String {
        self.paint("2", text)
    }

    fn header(self, text: &str) -> String {
        self.paint("1;36", text)
    }

    fn cyan(self, text: &str) -> String {
        self.paint("36", text)
    }

    fn green(self, text: &str) -> String {
        self.paint("32", text)
    }

    fn red_bold(self, text: &str) -> String {
        self.paint("1;31", text)
    }
}

fn color_enabled(no_color: bool, force_color: bool) -> bool {
    if no_color {
        return false;
    }
    if env::var_os("NO_COLOR").map(|v| !v.is_empty()).unwrap_or(false) {
        return false;
    }
    if matches!(env::var("TERM").ok().as_deref(), Some("dumb")) {
        return false;
    }
    if force_color {
        return true;
    }
    if let Ok(raw) = env::var("DATASHELL_COLOR") {
        match raw.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "on" | "always" | "yes" => return true,
            "0" | "false" | "off" | "never" | "no" => return false,
            _ => {}
        }
    }
    if matches!(
        env::var("CLICOLOR_FORCE").ok().as_deref(),
        Some(v) if !v.is_empty() && v != "0"
    ) {
        return true;
    }
    if matches!(env::var("CLICOLOR").ok().as_deref(), Some("0")) {
        return false;
    }
    io::stdout().is_terminal()
}

// ---------------------------------------------------------------------------
// Output modes and session settings
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Table,
    Json,
    Csv,
}

impl Mode {
    fn as_str(self) -> &'static str {
        match self {
            Mode::Table => "table",
            Mode::Json => "json",
            Mode::Csv => "csv",
        }
    }

    fn parse(raw: &str) -> Option<Mode> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "table" | "t" => Some(Mode::Table),
            "json" | "j" => Some(Mode::Json),
            "csv" | "c" => Some(Mode::Csv),
            _ => None,
        }
    }
}

struct Settings {
    mode: Mode,
    timer: bool,
    style: Style,
    interactive: bool,
}

// ---------------------------------------------------------------------------
// Command line parsing
// ---------------------------------------------------------------------------

enum Script {
    Exec(String),
    File(PathBuf),
}

struct Cli {
    db_path: Option<PathBuf>,
    scripts: Vec<Script>,
    serve: bool,
    serve_addr: Option<String>,
    no_color: bool,
    force_color: bool,
    help: bool,
    version: bool,
}

impl Cli {
    fn empty() -> Cli {
        Cli {
            db_path: None,
            scripts: Vec::new(),
            serve: false,
            serve_addr: None,
            no_color: false,
            force_color: false,
            help: false,
            version: false,
        }
    }
}

fn split_eq(arg: &str) -> Option<(&str, &str)> {
    if !arg.starts_with("--") {
        return None;
    }
    let idx = arg.find('=')?;
    Some((&arg[..idx], &arg[idx + 1..]))
}

fn looks_like_addr(raw: &str) -> bool {
    let t = raw.trim();
    if t.is_empty() {
        return false;
    }
    if t.contains(':') {
        return true;
    }
    if t.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let all_digits = t.chars().all(|c| c.is_ascii_digit());
    let ipv4_like = t.chars().all(|c| c.is_ascii_digit() || c == '.') && t.contains('.');
    all_digits || ipv4_like
}

fn normalize_addr(raw: &str) -> String {
    let t = raw.trim();
    if t.chars().all(|c| c.is_ascii_digit()) && !t.is_empty() {
        return format!("127.0.0.1:{}", t);
    }
    if !t.contains(':') {
        return format!("{}:8787", t);
    }
    t.to_string()
}

fn parse_args<I: Iterator<Item = String>>(args: I) -> Result<Cli, String> {
    let mut cli = Cli::empty();
    let mut args = args.peekable();
    let mut positional_only = false;

    while let Some(arg) = args.next() {
        if positional_only {
            cli.scripts.push(Script::File(PathBuf::from(arg)));
            continue;
        }
        if arg == "--" {
            positional_only = true;
            continue;
        }
        if let Some((flag, value)) = split_eq(&arg) {
            match flag {
                "--db" => {
                    if value.is_empty() {
                        return Err("--db requires a path".to_string());
                    }
                    cli.db_path = Some(PathBuf::from(value));
                    continue;
                }
                "--exec" => {
                    cli.scripts.push(Script::Exec(value.to_string()));
                    continue;
                }
                "--serve" => {
                    cli.serve = true;
                    if !value.is_empty() {
                        cli.serve_addr = Some(normalize_addr(value));
                    }
                    continue;
                }
                _ => return Err(format!("unknown option: {}", arg)),
            }
        }

        match arg.as_str() {
            "-h" | "--help" => cli.help = true,
            "-V" | "--version" => cli.version = true,
            "--no-color" => cli.no_color = true,
            "--color" => cli.force_color = true,
            "--db" => match args.next() {
                Some(value) if !value.is_empty() => cli.db_path = Some(PathBuf::from(value)),
                _ => return Err("--db requires a path".to_string()),
            },
            "-e" | "--exec" => match args.next() {
                Some(value) => cli.scripts.push(Script::Exec(value)),
                None => return Err(format!("{} requires a SQL string", arg)),
            },
            "--serve" => {
                cli.serve = true;
                let take_addr = match args.peek() {
                    Some(next) => !next.starts_with('-') && looks_like_addr(next),
                    None => false,
                };
                if take_addr {
                    if let Some(value) = args.next() {
                        cli.serve_addr = Some(normalize_addr(&value));
                    }
                }
            }
            other if other.starts_with('-') && other.len() > 1 => {
                return Err(format!("unknown option: {}", other));
            }
            other => cli.scripts.push(Script::File(PathBuf::from(other))),
        }
    }

    Ok(cli)
}

fn help_text() -> String {
    format!(
        "{name} {version} - interactive shell for Datacian / Datacql

USAGE:
    {name} [OPTIONS] [FILE]

OPTIONS:
    --db <PATH>          Open or create a journal-backed database (default: in-memory)
    -e, --exec <SQL>     Execute a Datacql script, print the results and exit
        --serve [ADDR]   Start the HTTP server (default {addr})
        --no-color       Disable ANSI colours
        --color          Force ANSI colours even when stdout is not a terminal
    -V, --version        Print version and exit
    -h, --help           Print this help and exit

ARGS:
    <FILE>               A .datacql or .sql script to execute, then exit

With no FILE, --exec or --serve, {name} starts an interactive REPL.
Inside the REPL type .help for meta-commands and .quit (or Ctrl-D) to exit.
",
        name = APP_NAME,
        version = VERSION,
        addr = DEFAULT_SERVE_ADDR
    )
}

fn meta_help_text() -> String {
    format!(
        "Meta-commands:
  .tables                 List tables and their row counts
  .schema [table]         Show CREATE TABLE statements for all or one table
  .functions              List built-in scalar and aggregate functions
  .read <file>            Execute a .datacql / .sql script from a file
  .mode table|json|csv    Set the result rendering mode (current: {{mode}})
  .timer on|off           Toggle timings in result footers (current: {{timer}})
  .clear                  Clear the terminal screen
  .help                   Show this help
  .quit / .exit           Leave {name} (Ctrl-D also works)

SQL tips:
  End statements with ';'. Incomplete statements continue at the '...>' prompt.
  SHOW TABLES;   DESCRIBE <table>;   SHOW FUNCTIONS;   EXPLAIN <statement>;
  Ctrl-D on an empty prompt exits; on a pending statement it runs the statement first.
",
        name = APP_NAME
    )
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

fn main() -> ExitCode {
    let cli = match parse_args(env::args().skip(1)) {
        Ok(cli) => cli,
        Err(message) => {
            eprintln!("{}: {}", APP_NAME, message);
            eprintln!("Try '{} --help' for usage.", APP_NAME);
            return ExitCode::from(2);
        }
    };

    if cli.help {
        print!("{}", help_text());
        return ExitCode::SUCCESS;
    }
    if cli.version {
        println!("{} {}", APP_NAME, VERSION);
        return ExitCode::SUCCESS;
    }

    if cli.serve {
        if !cli.scripts.is_empty() {
            eprintln!(
                "{}: --serve cannot be combined with --exec or a script file",
                APP_NAME
            );
            return ExitCode::from(2);
        }
        return run_serve(cli.serve_addr, cli.db_path);
    }

    let style = Style {
        enabled: color_enabled(cli.no_color, cli.force_color),
    };
    let stdin_tty = io::stdin().is_terminal();
    let stdout_tty = io::stdout().is_terminal();

    let mut db = match open_db(cli.db_path.as_deref()) {
        Ok(db) => db,
        Err(err) => {
            print_error(&err, "", &style);
            return ExitCode::from(1);
        }
    };

    if !cli.scripts.is_empty() {
        let settings = Settings {
            mode: Mode::Table,
            timer: true,
            style,
            interactive: false,
        };
        let mut ok = true;
        for script in &cli.scripts {
            let sql = match script {
                Script::Exec(sql) => sql.clone(),
                Script::File(path) => {
                    if path.as_os_str() == "-" {
                        let mut buffer = String::new();
                        match io::stdin().read_to_string(&mut buffer) {
                            Ok(_) => buffer,
                            Err(err) => {
                                let io_err = DbError::Io(format!("cannot read stdin: {}", err));
                                print_error(&io_err, "", &style);
                                ok = false;
                                break;
                            }
                        }
                    } else {
                        match fs::read_to_string(path) {
                            Ok(contents) => contents,
                            Err(err) => {
                                let io_err = DbError::Io(format!(
                                    "cannot read '{}': {}",
                                    path.display(),
                                    err
                                ));
                                print_error(&io_err, "", &style);
                                ok = false;
                                break;
                            }
                        }
                    }
                }
            };
            if !execute_sql(&mut db, &sql, &settings) {
                ok = false;
                break;
            }
        }
        return if ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        };
    }

    let mut settings = Settings {
        mode: Mode::Table,
        timer: true,
        style,
        interactive: stdin_tty && stdout_tty,
    };
    run_repl(&mut db, &mut settings);
    ExitCode::SUCCESS
}

fn open_db(path: Option<&Path>) -> Result<Database, DbError> {
    match path {
        Some(p) => open_database(p),
        None => Ok(Database::new()),
    }
}

fn run_serve(addr: Option<String>, db_path: Option<PathBuf>) -> ExitCode {
    let addr = addr.unwrap_or_else(|| DEFAULT_SERVE_ADDR.to_string());
    let web_root = if Path::new("dist").is_dir() {
        Some(PathBuf::from("dist"))
    } else {
        None
    };
    let config = ServerConfig {
        addr,
        data_path: db_path,
        web_root,
        ..ServerConfig::default()
    };
    match serve(config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            print_error(&err, "", &Style { enabled: false });
            ExitCode::from(1)
        }
    }
}

// ---------------------------------------------------------------------------
// Input completeness scanning
// ---------------------------------------------------------------------------

#[derive(Default)]
struct BufInfo {
    has_code: bool,
    has_semicolon: bool,
    in_string: bool,
    in_comment: bool,
}

enum ScanState {
    Normal,
    SingleQuote,
    DoubleQuote,
    Backtick,
    Bracket,
    LineComment,
    BlockComment,
}

/// Scans a SQL buffer for a top-level statement terminator while respecting
/// string literals, quoted identifiers, line comments and block comments.
fn scan_sql(sql: &str) -> BufInfo {
    let mut info = BufInfo::default();
    let mut chars = sql.chars().peekable();
    let mut state = ScanState::Normal;
    // Block comments nest, exactly as the lexer treats them: `/* a /* b */ c */`
    // is one comment, so a `;` inside the outer body never ends a statement.
    let mut block_depth: usize = 0;

    while let Some(ch) = chars.next() {
        match state {
            ScanState::Normal => match ch {
                '-' => {
                    if chars.peek() == Some(&'-') {
                        chars.next();
                        state = ScanState::LineComment;
                    } else {
                        info.has_code = true;
                    }
                }
                '/' => {
                    if chars.peek() == Some(&'*') {
                        chars.next();
                        block_depth = 1;
                        state = ScanState::BlockComment;
                    } else {
                        info.has_code = true;
                    }
                }
                '\'' => {
                    info.has_code = true;
                    state = ScanState::SingleQuote;
                }
                '"' => {
                    info.has_code = true;
                    state = ScanState::DoubleQuote;
                }
                '`' => {
                    info.has_code = true;
                    state = ScanState::Backtick;
                }
                '[' => {
                    info.has_code = true;
                    state = ScanState::Bracket;
                }
                ';' => {
                    info.has_code = true;
                    info.has_semicolon = true;
                }
                c if c.is_whitespace() => {}
                _ => info.has_code = true,
            },
            ScanState::LineComment => {
                if ch == '\n' {
                    state = ScanState::Normal;
                }
            }
            ScanState::BlockComment => {
                if ch == '/' && chars.peek() == Some(&'*') {
                    chars.next();
                    block_depth = block_depth.saturating_add(1);
                } else if ch == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    block_depth = block_depth.saturating_sub(1);
                    if block_depth == 0 {
                        state = ScanState::Normal;
                    }
                }
            }
            ScanState::SingleQuote => {
                if ch == '\'' {
                    if chars.peek() == Some(&'\'') {
                        chars.next();
                    } else {
                        state = ScanState::Normal;
                    }
                }
            }
            ScanState::DoubleQuote => {
                if ch == '"' {
                    if chars.peek() == Some(&'"') {
                        chars.next();
                    } else {
                        state = ScanState::Normal;
                    }
                }
            }
            ScanState::Backtick => {
                if ch == '`' {
                    state = ScanState::Normal;
                }
            }
            ScanState::Bracket => {
                if ch == ']' {
                    state = ScanState::Normal;
                }
            }
        }
    }

    match state {
        ScanState::SingleQuote
        | ScanState::DoubleQuote
        | ScanState::Backtick
        | ScanState::Bracket => info.in_string = true,
        ScanState::BlockComment => info.in_comment = true,
        _ => {}
    }
    info
}

// ---------------------------------------------------------------------------
// REPL
// ---------------------------------------------------------------------------

fn print_banner(style: Style) {
    let title = format!("{} {}", APP_NAME, VERSION);
    println!("{}", style.header(&title));
    println!(
        "{}",
        style.dim("Datacian interactive shell - Datacql over an embeddable Rust engine")
    );
    println!(
        "{}",
        style.dim("Tips: end statements with ';' | .help lists meta-commands | .quit or Ctrl-D exits")
    );
    println!();
}

fn run_repl(db: &mut Database, settings: &mut Settings) {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut buffer = String::new();

    if settings.interactive {
        print_banner(settings.style);
    }

    loop {
        if settings.interactive {
            let prompt = if buffer.is_empty() {
                settings.style.paint("1;36", PRIMARY_PROMPT)
            } else {
                settings.style.dim(CONTINUATION_PROMPT)
            };
            let stdout = io::stdout();
            let mut out = stdout.lock();
            let _ = write!(out, "{}", prompt);
            let _ = out.flush();
        }

        let mut line = String::new();
        let read = match reader.read_line(&mut line) {
            Ok(n) => n,
            Err(err) => {
                eprintln!("{}: IO_ERROR: {}", APP_NAME, err);
                break;
            }
        };

        if read == 0 {
            if settings.interactive {
                println!();
            }
            let pending = buffer.trim().to_string();
            if !pending.is_empty() {
                let _ = execute_sql(db, &pending, settings);
            }
            break;
        }

        let stripped = line.trim_end_matches(|c| c == '\n' || c == '\r');

        if buffer.is_empty() {
            let trimmed = stripped.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.starts_with('.') {
                if handle_meta(trimmed, db, settings) {
                    break;
                }
                continue;
            }
        }

        if !buffer.is_empty() {
            buffer.push('\n');
        }
        buffer.push_str(stripped);

        let info = scan_sql(&buffer);
        if !info.has_code {
            buffer.clear();
            continue;
        }
        if info.in_string || info.in_comment || !info.has_semicolon {
            continue;
        }

        let sql = std::mem::take(&mut buffer);
        let _ = execute_sql(db, &sql, settings);
    }
}

/// Returns `true` when the REPL should exit.
fn handle_meta(line: &str, db: &mut Database, settings: &mut Settings) -> bool {
    let trimmed = line.trim();
    let mut parts = trimmed.splitn(2, |c: char| c.is_whitespace());
    let cmd_raw = parts.next().unwrap_or("");
    let rest = parts.next().unwrap_or("").trim();
    let cmd = cmd_raw.trim_end_matches(';').to_ascii_lowercase();

    match cmd.as_str() {
        ".quit" | ".exit" | ".q" => return true,
        ".tables" | ".dt" => cmd_tables(db, settings),
        ".schema" => cmd_schema(rest, db, settings),
        ".functions" => {
            let _ = execute_sql(db, "SHOW FUNCTIONS;", settings);
        }
        ".read" | ".r" => cmd_read(rest, db, settings),
        ".mode" => cmd_mode(rest, settings),
        ".timer" => cmd_timer(rest, settings),
        ".clear" => {
            if io::stdout().is_terminal() {
                let stdout = io::stdout();
                let mut out = stdout.lock();
                let _ = write!(out, "\x1b[2J\x1b[H");
                let _ = out.flush();
            }
        }
        ".help" | ".h" | ".?" => cmd_help(settings),
        other => {
            eprintln!(
                "unknown command: {} (type .help for available commands)",
                other
            );
        }
    }
    false
}

fn cmd_help(settings: &Settings) {
    let body = meta_help_text()
        .replace("{mode}", settings.mode.as_str())
        .replace("{timer}", if settings.timer { "on" } else { "off" });
    println!("{}", body.trim_end());
}

fn cmd_tables(db: &Database, settings: &Settings) {
    let started = Instant::now();
    let mut rows: Vec<Row> = Vec::new();
    for table in db.tables_sorted() {
        rows.push(vec![
            Value::Text(table.schema.name.clone()),
            Value::Integer(table.row_count() as i64),
        ]);
    }
    let result = QueryResult::select(
        vec!["table".to_string(), "rows".to_string()],
        vec!["TEXT".to_string(), "INTEGER".to_string()],
        rows,
    );
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    let stdout = io::stdout();
    let mut out = stdout.lock();
    render_result(&mut out, &result, ms, settings);
    let _ = out.flush();
}

fn cmd_schema(rest: &str, db: &Database, settings: &Settings) {
    let target = unquote_arg(rest);
    let stdout = io::stdout();
    let mut out = stdout.lock();
    if target.is_empty() {
        let tables = db.tables_sorted();
        if tables.is_empty() {
            let _ = writeln!(
                out,
                "{}",
                settings
                    .style
                    .dim("No tables yet. Try: CREATE TABLE t (id INTEGER PRIMARY KEY);")
            );
        } else {
            for (i, table) in tables.iter().enumerate() {
                if i > 0 {
                    let _ = writeln!(out);
                }
                let _ = writeln!(out, "{}", table_ddl(table));
            }
        }
    } else {
        match db.table(target.as_str()) {
            Ok(table) => {
                let _ = writeln!(out, "{}", table_ddl(table));
            }
            Err(err) => {
                drop(out);
                print_error(&err, "", &settings.style);
                return;
            }
        }
    }
    let _ = out.flush();
}

fn cmd_read(rest: &str, db: &mut Database, settings: &Settings) {
    let path = unquote_arg(rest);
    if path.is_empty() {
        eprintln!("usage: .read <file>");
        return;
    }
    match fs::read_to_string(&path) {
        Ok(script) => {
            let _ = execute_sql(db, &script, settings);
        }
        Err(err) => {
            let io_err = DbError::Io(format!("cannot read '{}': {}", path, err));
            print_error(&io_err, "", &settings.style);
        }
    }
}

fn cmd_mode(rest: &str, settings: &mut Settings) {
    let arg = rest.split_whitespace().next().unwrap_or("");
    if arg.is_empty() {
        println!("mode: {}", settings.mode.as_str());
        return;
    }
    match Mode::parse(arg) {
        Some(mode) => settings.mode = mode,
        None => eprintln!(
            "usage: .mode table|json|csv (current: {})",
            settings.mode.as_str()
        ),
    }
}

fn cmd_timer(rest: &str, settings: &mut Settings) {
    match rest.trim().to_ascii_lowercase().as_str() {
        "" => println!("timer: {}", if settings.timer { "on" } else { "off" }),
        "on" | "true" | "1" | "yes" => settings.timer = true,
        "off" | "false" | "0" | "no" => settings.timer = false,
        _ => eprintln!("usage: .timer on|off"),
    }
}

fn unquote_arg(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2 {
        let bytes = t.as_bytes();
        let first = bytes[0];
        let last = bytes[t.len() - 1];
        if (first == b'"' && last == b'"')
            || (first == b'\'' && last == b'\'')
            || (first == b'`' && last == b'`')
        {
            return t[1..t.len() - 1].to_string();
        }
    }
    t.to_string()
}

// ---------------------------------------------------------------------------
// Schema rendering (`.schema`)
// ---------------------------------------------------------------------------

fn table_ddl(table: &Table) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "CREATE TABLE {} (\n",
        quote_ident(&table.schema.name)
    ));
    let lines: Vec<String> = table
        .schema
        .columns
        .iter()
        .map(|col| format!("  {}", column_ddl(col)))
        .collect();
    out.push_str(&lines.join(",\n"));
    out.push_str("\n);");
    for index in table.indexes.values() {
        out.push_str(&format!(
            "\nCREATE {}INDEX {} ON {} ({});",
            if index.unique { "UNIQUE " } else { "" },
            quote_ident(&index.name),
            quote_ident(&index.table),
            quote_ident(&index.column)
        ));
    }
    out
}

fn column_ddl(column: &Column) -> String {
    let mut parts: Vec<String> = vec![
        quote_ident(&column.name),
        column.data_type.name().to_string(),
    ];
    if column.primary_key {
        parts.push("PRIMARY KEY".to_string());
    }
    if !column.nullable && !column.primary_key {
        parts.push("NOT NULL".to_string());
    }
    if column.unique {
        parts.push("UNIQUE".to_string());
    }
    if let Some(default) = &column.default {
        parts.push(format!("DEFAULT {}", literal_ddl(default)));
    }
    parts.join(" ")
}

fn literal_ddl(value: &Value) -> String {
    match value {
        Value::Null => "NULL".to_string(),
        Value::Integer(i) => i.to_string(),
        Value::Float(f) => f.to_string(),
        Value::Text(s) => format!("'{}'", s.replace('\'', "''")),
        Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        Value::Timestamp(ms) => format!("'{}'", Value::Timestamp(*ms).display()),
    }
}

fn quote_ident(name: &str) -> String {
    let first_ok = matches!(name.chars().next(), Some(c) if c.is_ascii_alphabetic() || c == '_');
    let simple = first_ok && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if simple {
        name.to_string()
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

// ---------------------------------------------------------------------------
// SQL execution and result rendering
// ---------------------------------------------------------------------------

/// Executes a script and prints every result. Returns `false` on engine error.
fn execute_sql(db: &mut Database, sql: &str, settings: &Settings) -> bool {
    let info = scan_sql(sql);
    if !info.has_code {
        return true;
    }

    let started = Instant::now();
    let outcome = run_sql(db, sql);
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;

    match outcome {
        Ok(results) => {
            let stdout = io::stdout();
            let mut out = stdout.lock();
            for result in &results {
                if result.kind == ResultKind::Info
                    && result.columns.is_empty()
                    && result.rows.is_empty()
                    && result.message == "Empty query"
                {
                    continue;
                }
                render_result(&mut out, result, elapsed_ms, settings);
            }
            let _ = out.flush();
            true
        }
        Err(err) => {
            print_error(&err, sql, &settings.style);
            false
        }
    }
}

fn render_result<W: Write>(
    out: &mut W,
    result: &QueryResult,
    fallback_ms: f64,
    settings: &Settings,
) {
    let ms = if result.elapsed_ms > 0.0 {
        result.elapsed_ms
    } else {
        fallback_ms
    };
    match settings.mode {
        Mode::Json => {
            let _ = writeln!(out, "{}", result.to_json());
        }
        Mode::Csv => render_csv(out, result),
        Mode::Table => render_pretty(out, result, ms, settings),
    }
}

fn footer_rows(n: usize, ms: f64, settings: &Settings) -> String {
    let text = if settings.timer {
        format!("{} row(s) in {:.2} ms", n, ms)
    } else {
        format!("{} row(s)", n)
    };
    settings.style.dim(&text)
}

fn footer_plan(n: usize, ms: f64, settings: &Settings) -> String {
    let text = if settings.timer {
        format!("{} plan step(s) in {:.2} ms", n, ms)
    } else {
        format!("{} plan step(s)", n)
    };
    settings.style.dim(&text)
}

fn render_pretty<W: Write>(
    out: &mut W,
    result: &QueryResult,
    ms: f64,
    settings: &Settings,
) {
    let style = settings.style;

    if result.kind == ResultKind::Explain && !result.plan.is_empty() {
        let _ = writeln!(out, "{}", style.header("QUERY PLAN"));
        for (i, step) in result.plan.iter().enumerate() {
            let _ = writeln!(out, "  {} {}", style.dim(&format!("{}.", i + 1)), step);
        }
        let _ = writeln!(out, "{}", footer_plan(result.plan.len(), ms, settings));
        return;
    }

    if !result.columns.is_empty() {
        let _ = write_table(out, &result.columns, &result.rows, style);
        let _ = writeln!(out, "{}", footer_rows(result.rows.len(), ms, settings));
        return;
    }

    match result.kind {
        ResultKind::Empty => {
            if !result.message.is_empty() {
                let _ = writeln!(out, "{}", style.dim(&result.message));
            }
        }
        ResultKind::Mutation => {
            let msg = if result.message.is_empty() {
                format!("OK, {} row(s) affected", result.rows_affected)
            } else {
                result.message.clone()
            };
            let _ = writeln!(out, "{}", style.green(&msg));
        }
        ResultKind::Ddl => {
            let msg = if result.message.is_empty() {
                "OK".to_string()
            } else {
                result.message.clone()
            };
            let _ = writeln!(out, "{}", style.green(&msg));
        }
        ResultKind::Info => {
            if !result.message.is_empty() {
                let _ = writeln!(out, "{}", style.cyan(&result.message));
            }
        }
        ResultKind::Select => {
            let _ = writeln!(out, "{}", footer_rows(result.rows.len(), ms, settings));
        }
        ResultKind::Explain => {
            if !result.message.is_empty() {
                let _ = writeln!(out, "{}", style.cyan(&result.message));
            }
        }
    }
}

fn render_csv<W: Write>(out: &mut W, result: &QueryResult) {
    if result.columns.is_empty() {
        if !result.message.is_empty() {
            let _ = writeln!(out, "{}", result.message);
        }
        return;
    }
    let header = result
        .columns
        .iter()
        .map(|name| csv_field(name))
        .collect::<Vec<_>>()
        .join(",");
    let _ = writeln!(out, "{}", header);
    for row in &result.rows {
        let cells = result
            .columns
            .iter()
            .enumerate()
            .map(|(i, _)| match row.get(i) {
                None | Some(Value::Null) => String::new(),
                Some(Value::Text(s)) => csv_field(s),
                Some(other) => csv_field(&other.display()),
            })
            .collect::<Vec<_>>()
            .join(",");
        let _ = writeln!(out, "{}", cells);
    }
}

fn csv_field(input: &str) -> String {
    if input.contains(',') || input.contains('"') || input.contains('\n') || input.contains('\r') {
        let mut out = String::with_capacity(input.len() + 2);
        out.push('"');
        for ch in input.chars() {
            if ch == '"' {
                out.push('"');
                out.push('"');
            } else {
                out.push(ch);
            }
        }
        out.push('"');
        out
    } else {
        input.to_string()
    }
}

struct Cell {
    text: String,
    is_null: bool,
    right_align: bool,
}

fn write_table<W: Write>(
    out: &mut W,
    columns: &[String],
    rows: &[Row],
    style: Style,
) -> io::Result<()> {
    let max_row_cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    let ncols = columns.len().max(max_row_cols);
    if ncols == 0 {
        return Ok(());
    }

    let mut headers: Vec<String> = Vec::with_capacity(ncols);
    for j in 0..ncols {
        let raw = match columns.get(j) {
            Some(name) if !name.is_empty() => name.clone(),
            Some(_) if j < columns.len() => format!("col_{}", j + 1),
            _ => format!("col_{}", j + 1),
        };
        let clean = truncate_to_width(&sanitize_inline(&raw), MAX_COL_WIDTH);
        headers.push(clean);
    }

    let mut widths: Vec<usize> = headers
        .iter()
        .map(|h| display_width(h).max(1))
        .collect();
    let mut rendered_rows: Vec<Vec<Cell>> = Vec::with_capacity(rows.len());

    for row in rows {
        let mut rendered_row = Vec::with_capacity(ncols);
        for j in 0..ncols {
            let cell = match row.get(j) {
                None | Some(Value::Null) => Cell {
                    text: "NULL".to_string(),
                    is_null: true,
                    right_align: false,
                },
                Some(value) => {
                    let clean =
                        truncate_to_width(&sanitize_inline(&value.display()), MAX_COL_WIDTH);
                    Cell {
                        text: clean,
                        is_null: false,
                        right_align: matches!(
                            value,
                            Value::Integer(_) | Value::Float(_) | Value::Timestamp(_)
                        ),
                    }
                }
            };
            let w = display_width(&cell.text);
            if j < widths.len() && w > widths[j] {
                widths[j] = w;
            }
            rendered_row.push(cell);
        }
        rendered_rows.push(rendered_row);
    }

    let border = make_border(&widths);
    let border_line = style.dim(&border);

    let _ = writeln!(out, "{}", border_line);

    let mut header_line = String::from("|");
    for (j, header) in headers.iter().enumerate() {
        let width = widths.get(j).copied().unwrap_or(1);
        header_line.push(' ');
        header_line.push_str(&style.header(&pad_right(header, width)));
        header_line.push_str(" |");
    }
    let _ = writeln!(out, "{}", header_line);
    let _ = writeln!(out, "{}", border_line);

    for row in &rendered_rows {
        let mut line = String::from("|");
        for (j, cell) in row.iter().enumerate() {
            let width = widths.get(j).copied().unwrap_or(1);
            let padded = if cell.right_align {
                pad_left(&cell.text, width)
            } else {
                pad_right(&cell.text, width)
            };
            let shown = if cell.is_null {
                style.dim(&padded)
            } else {
                padded
            };
            line.push(' ');
            line.push_str(&shown);
            line.push_str(" |");
        }
        let _ = writeln!(out, "{}", line);
    }

    let _ = writeln!(out, "{}", border_line);
    Ok(())
}

fn make_border(widths: &[usize]) -> String {
    let mut border = String::from("+");
    for width in widths {
        for _ in 0..(width + 2) {
            border.push('-');
        }
        border.push('+');
    }
    border
}

fn sanitize_inline(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push('?'),
            c => out.push(c),
        }
    }
    out
}

fn char_width(ch: char) -> usize {
    let cp = ch as u32;
    if cp < 0x20 || (0x7f..0xa0).contains(&cp) {
        return 0;
    }
    if (0x0300..=0x036f).contains(&cp) {
        return 0;
    }
    let wide = (0x1100..=0x115f).contains(&cp)
        || (0x2e80..=0xa4cf).contains(&cp)
        || (0xac00..=0xd7a3).contains(&cp)
        || (0xf900..=0xfaff).contains(&cp)
        || (0xfe30..=0xfe6f).contains(&cp)
        || (0xff00..=0xff60).contains(&cp)
        || (0xffe0..=0xffe6).contains(&cp)
        || (0x1f300..=0x1f64f).contains(&cp)
        || (0x20000..=0x3fffd).contains(&cp);
    if wide {
        2
    } else {
        1
    }
}

fn display_width(input: &str) -> usize {
    input.chars().map(char_width).sum()
}

fn truncate_to_width(input: &str, max_width: usize) -> String {
    if display_width(input) <= max_width {
        return input.to_string();
    }
    if max_width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for ch in input.chars() {
        let w = char_width(ch);
        if used + w + 1 > max_width {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('\u{2026}');
    out
}

fn pad_right(input: &str, width: usize) -> String {
    let w = display_width(input);
    if w >= width {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len() + (width - w));
    out.push_str(input);
    for _ in 0..(width - w) {
        out.push(' ');
    }
    out
}

fn pad_left(input: &str, width: usize) -> String {
    let w = display_width(input);
    if w >= width {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len() + (width - w));
    for _ in 0..(width - w) {
        out.push(' ');
    }
    out.push_str(input);
    out
}

// ---------------------------------------------------------------------------
// Error rendering (`CODE: message` plus optional line/column caret)
// ---------------------------------------------------------------------------

fn print_error(err: &DbError, sql: &str, style: &Style) {
    eprintln!("{}: {}", style.red_bold(err.code()), err.message());
    if let Some((line, column)) = extract_location(err.message()) {
        print_caret(sql, line, column, *style);
    }
}

fn extract_location(message: &str) -> Option<(u32, u32)> {
    let lower = message.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0usize;
    while i + 4 <= bytes.len() {
        let is_line = &bytes[i..i + 4] == b"line"
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
            && (i + 4 == bytes.len() || !bytes[i + 4].is_ascii_alphanumeric());
        if is_line {
            let mut j = i + 4;
            while j < bytes.len()
                && (bytes[j] == b' ' || bytes[j] == b'\t' || bytes[j] == b':' || bytes[j] == b'=')
            {
                j += 1;
            }
            let start = j;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > start {
                if let Some(line) = parse_u32(&bytes[start..j]) {
                    let column = find_column_after(&bytes[j..]).unwrap_or(1);
                    return Some((line, column));
                }
            }
        }
        i += 1;
    }
    None
}

fn find_column_after(tail: &[u8]) -> Option<u32> {
    // Direct "line L:C" form.
    let mut k = 0usize;
    while k < tail.len() && (tail[k] == b' ' || tail[k] == b'\t') {
        k += 1;
    }
    if k < tail.len() && tail[k] == b':' {
        k += 1;
        while k < tail.len() && (tail[k] == b' ' || tail[k] == b'\t') {
            k += 1;
        }
        let start = k;
        while k < tail.len() && tail[k].is_ascii_digit() {
            k += 1;
        }
        if k > start {
            if let Some(col) = parse_u32(&tail[start..k]) {
                return Some(col);
            }
        }
    }

    for word in [b"column".as_slice(), b"col".as_slice(), b"char".as_slice()] {
        let wlen = word.len();
        let mut i = 0usize;
        while i + wlen <= tail.len() {
            let matched = &tail[i..i + wlen] == word
                && (i == 0 || !tail[i - 1].is_ascii_alphanumeric())
                && (i + wlen == tail.len() || !tail[i + wlen].is_ascii_alphanumeric());
            if matched {
                let mut j = i + wlen;
                while j < tail.len()
                    && (tail[j] == b' '
                        || tail[j] == b'\t'
                        || tail[j] == b':'
                        || tail[j] == b'=')
                {
                    j += 1;
                }
                let start = j;
                while j < tail.len() && tail[j].is_ascii_digit() {
                    j += 1;
                }
                if j > start {
                    if let Some(col) = parse_u32(&tail[start..j]) {
                        return Some(col);
                    }
                }
            }
            i += 1;
        }
    }
    None
}

fn parse_u32(bytes: &[u8]) -> Option<u32> {
    let text = std::str::from_utf8(bytes).ok()?;
    text.parse::<u32>().ok()
}

fn print_caret(sql: &str, line: u32, column: u32, style: Style) {
    let line_idx = line.saturating_sub(1) as usize;
    let line_no = line.to_string();
    let gutter = " ".repeat(line_no.len());

    eprintln!(
        "  {} line {}, column {}",
        style.dim("-->"),
        line,
        column
    );

    let source_opt = sql.split('\n').nth(line_idx);
    let source = match source_opt {
        Some(raw) => raw.trim_end_matches('\r'),
        None => "",
    };

    eprintln!("{} {}", gutter, style.dim("|"));
    eprintln!("{} {} {}", style.dim(&line_no), style.dim("|"), source);

    let target = column.saturating_sub(1) as usize;
    let mut caret_pad = String::new();
    let mut used = 0usize;
    for ch in source.chars() {
        if used >= target {
            break;
        }
        if ch == '\t' {
            caret_pad.push_str("    ");
            used += 4;
        } else {
            caret_pad.push(' ');
            used += char_width(ch);
        }
    }
    eprintln!(
        "{} {} {}{}",
        gutter,
        style.dim("|"),
        caret_pad,
        style.red_bold("^")
    );
}
