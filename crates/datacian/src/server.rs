//! Datacian HTTP API and static file server. Pure `std`: one thread per
//! connection, HTTP/1.1 with `Connection: close`, JSON endpoints under `/api`.
//!
//! Endpoints:
//!   POST /api/query      {"sql": "..."}            -> results or a structured error
//!   GET  /api/schema                               -> tables, columns, indexes
//!   GET  /api/health                               -> engine and version
//!   GET  /api/functions                            -> Datacql function catalog
//!   GET  /*                                        -> built UI assets from `web_root`

use std::fs;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::storage::Database;
use crate::types::{json_escape, value_to_json, DbError, Index, QueryResult, Table};
use crate::DbResult;

const JSON_CT: &str = "application/json; charset=utf-8";
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(15);

/// Configuration for [`serve`].
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub addr: String,
    pub data_path: Option<PathBuf>,
    pub web_root: Option<PathBuf>,
    /// Browser origins allowed to call `/api/*` cross-origin. Empty (the default)
    /// means same-origin only: every other origin is refused with 403.
    pub allowed_origins: Vec<String>,
    /// Optional shared secret required on `/api/*` via `x-datacian-token` or
    /// `Authorization: Bearer`. `None` (the default) leaves the API open to
    /// whatever can reach the listener.
    pub token: Option<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            addr: "127.0.0.1:8787".to_string(),
            data_path: None,
            web_root: None,
            allowed_origins: Vec::new(),
            token: None,
        }
    }
}

/// Access rules enforced on every `/api/*` request, derived from [`ServerConfig`].
#[derive(Debug, Clone, Default)]
struct Policy {
    allowed_origins: Vec<String>,
    token: Option<String>,
}

impl Policy {
    fn from_config(config: &ServerConfig) -> Self {
        Policy {
            allowed_origins: config.allowed_origins.clone(),
            token: config.token.clone(),
        }
    }

    fn origin_allowed(&self, origin: &str) -> bool {
        self.allowed_origins.iter().any(|allowed| allowed == origin)
    }

    fn authorizes(&self, request: &Request) -> bool {
        match &self.token {
            None => true,
            Some(expected) => match request.api_token() {
                Some(provided) => constant_time_eq(provided.as_bytes(), expected.as_bytes()),
                None => false,
            },
        }
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Binds `config.addr` and serves the API (and optional static UI) until the
/// process is stopped. Each connection is handled on its own thread over a
/// shared, mutex-guarded `Database`.
pub fn serve(config: ServerConfig) -> DbResult<()> {
    let db = match &config.data_path {
        Some(path) => crate::open_database(path)?,
        None => Database::new(),
    };
    let db = Arc::new(Mutex::new(db));
    let listener = TcpListener::bind(&config.addr)
        .map_err(|err| DbError::Io(format!("failed to bind {}: {}", config.addr, err)))?;
    let local = listener
        .local_addr()
        .map(|addr| addr.to_string())
        .unwrap_or_else(|_| config.addr.clone());
    eprintln!("datacian {} listening on http://{}", crate::VERSION, local);
    match &config.web_root {
        Some(root) if root.is_dir() => eprintln!("serving UI assets from {}", root.display()),
        Some(root) => eprintln!("web root {} does not exist; static hosting disabled", root.display()),
        None => {}
    }

    let web_root = config.web_root.clone();
    let policy = Policy::from_config(&config);
    if policy.token.is_some() {
        eprintln!("api token required on /api/*");
    }
    if !policy.allowed_origins.is_empty() {
        eprintln!(
            "cross-origin API access allowed for: {}",
            policy.allowed_origins.join(", ")
        );
    }
    for incoming in listener.incoming() {
        let stream = match incoming {
            Ok(stream) => stream,
            Err(_) => continue,
        };
        let db = Arc::clone(&db);
        let web_root = web_root.clone();
        let policy = policy.clone();
        std::thread::spawn(move || {
            let _ = handle_connection(stream, &db, web_root.as_deref(), &policy);
        });
    }
    Ok(())
}

/// A parsed HTTP request. Only the pieces the API needs are retained.
#[derive(Debug, Clone)]
struct Request {
    method: String,
    target: String,
    body: Vec<u8>,
    /// Request headers: lower-cased names, trimmed values, in wire order.
    headers: Vec<(String, String)>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// Shared secret supplied as `x-datacian-token` or `Authorization: Bearer`.
    fn api_token(&self) -> Option<String> {
        if let Some(value) = self.header("x-datacian-token") {
            return Some(value.to_string());
        }
        let value = self.header("authorization")?;
        let (scheme, token) = value.split_once(char::is_whitespace)?;
        scheme.eq_ignore_ascii_case("bearer").then(|| token.trim().to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApiRoute {
    Query,
    Schema,
    Health,
    Functions,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum StaticResolution {
    File(PathBuf),
    NotFound,
    Forbidden,
}

fn handle_connection(
    mut stream: TcpStream,
    db: &Arc<Mutex<Database>>,
    web_root: Option<&Path>,
    policy: &Policy,
) -> io::Result<()> {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    match read_request(&mut stream) {
        Ok(request) => handle_request(&mut stream, &request, db, web_root, policy),
        Err(message) => write_plain(&mut stream, 400, &message),
    }
}

fn read_request(stream: &mut TcpStream) -> Result<Request, String> {
    let mut buf: Vec<u8> = Vec::with_capacity(2048);
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = find_bytes(&buf, b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err("request headers exceed the 64 KiB limit".to_string());
        }
        let read = stream
            .read(&mut chunk)
            .map_err(|err| format!("failed to read request: {}", err))?;
        if read == 0 {
            return Err("connection closed before the request was complete".to_string());
        }
        buf.extend_from_slice(&chunk[..read]);
    };

    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| "malformed request line: missing method".to_string())?
        .to_ascii_uppercase();
    let target = parts
        .next()
        .ok_or_else(|| "malformed request line: missing target".to_string())?
        .to_string();
    let version = parts.next().unwrap_or("HTTP/1.1");
    if !version.starts_with("HTTP/") {
        return Err("malformed request line: unsupported protocol".to_string());
    }

    let mut content_length: usize = 0;
    let mut saw_length = false;
    let mut chunked = false;
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim();
            if name == "content-length" {
                if saw_length {
                    return Err("duplicate Content-Length header".to_string());
                }
                saw_length = true;
                content_length = value
                    .parse::<usize>()
                    .map_err(|_| "invalid Content-Length header".to_string())?;
            } else if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            }
            headers.push((name, value.to_string()));
        }
    }
    if chunked {
        return Err("Transfer-Encoding: chunked is not supported; send Content-Length".to_string());
    }
    if content_length > MAX_BODY_BYTES {
        return Err("request body exceeds the 1 MiB limit".to_string());
    }

    let mut body: Vec<u8> = buf[header_end + 4..].to_vec();
    while body.len() < content_length {
        let read = stream
            .read(&mut chunk)
            .map_err(|err| format!("failed to read request body: {}", err))?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    if body.len() < content_length {
        return Err("request body is shorter than Content-Length".to_string());
    }
    body.truncate(content_length);

    Ok(Request {
        method,
        target,
        body,
        headers,
    })
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|window| window == needle)
}

fn split_target(target: &str) -> (&str, Option<&str>) {
    match target.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (target, None),
    }
}

fn percent_decode(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hi = hex_value(*bytes.get(i + 1)?)?;
                let lo = hex_value(*bytes.get(i + 2)?)?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn classify_api(path: &str) -> Option<ApiRoute> {
    let normalized = path.trim_end_matches('/');
    match normalized {
        "/api/query" => Some(ApiRoute::Query),
        "/api/schema" => Some(ApiRoute::Schema),
        "/api/health" => Some(ApiRoute::Health),
        "/api/functions" => Some(ApiRoute::Functions),
        _ => None,
    }
}

/// Resolves a decoded URL path beneath `root`, refusing traversal attempts.
/// Extensionless unknown paths fall back to `index.html` so the single-page
/// workbench survives a refresh on a nested route.
fn resolve_static(root: &Path, decoded_path: &str) -> StaticResolution {
    if decoded_path.contains('\0') || decoded_path.contains('\\') {
        return StaticResolution::Forbidden;
    }
    let mut relative = PathBuf::new();
    for segment in decoded_path.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return StaticResolution::Forbidden;
        }
        relative.push(segment);
    }
    for component in relative.components() {
        match component {
            Component::Normal(_) => {}
            _ => return StaticResolution::Forbidden,
        }
    }

    let candidate = if relative.as_os_str().is_empty() {
        root.join("index.html")
    } else {
        root.join(&relative)
    };
    if candidate.is_file() {
        return StaticResolution::File(candidate);
    }
    if candidate.is_dir() {
        let index = candidate.join("index.html");
        if index.is_file() {
            return StaticResolution::File(index);
        }
    }
    let has_extension = relative
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.contains('.'))
        .unwrap_or(false);
    if !has_extension {
        let index = root.join("index.html");
        if index.is_file() {
            return StaticResolution::File(index);
        }
    }
    StaticResolution::NotFound
}

fn mime_for_path(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "txt" => "text/plain; charset=utf-8",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

// ---------------------------------------------------------------------------
// Request body: a minimal, strict JSON reader for {"sql": "..."}
// ---------------------------------------------------------------------------

/// Extracts the `sql` string from a `{"sql": "..."}` request body.
fn parse_query_body(body_text: &str) -> Result<String, String> {
    let bytes = body_text.as_bytes();
    let mut i = skip_ws(bytes, 0);
    if bytes.get(i) != Some(&b'{') {
        return Err("request body must be a JSON object like {\"sql\": \"SELECT 1\"}".to_string());
    }
    i = skip_ws(bytes, i + 1);
    let mut sql: Option<String> = None;
    if bytes.get(i) == Some(&b'}') {
        return Err("request body is missing the \"sql\" field".to_string());
    }
    loop {
        i = skip_ws(bytes, i);
        if bytes.get(i) != Some(&b'"') {
            return Err("malformed JSON: expected a string key".to_string());
        }
        let (key, next) = parse_json_string(body_text, i)?;
        i = skip_ws(bytes, next);
        if bytes.get(i) != Some(&b':') {
            return Err("malformed JSON: expected ':' after a key".to_string());
        }
        i = skip_ws(bytes, i + 1);
        if key == "sql" {
            if bytes.get(i) != Some(&b'"') {
                return Err("the \"sql\" field must be a JSON string".to_string());
            }
            let (value, after) = parse_json_string(body_text, i)?;
            sql = Some(value);
            i = skip_ws(bytes, after);
        } else {
            let after = skip_json_value(bytes, i)?;
            i = skip_ws(bytes, after);
        }
        match bytes.get(i) {
            Some(b',') => i += 1,
            Some(b'}') => {
                i += 1;
                break;
            }
            _ => return Err("malformed JSON: expected ',' or '}'".to_string()),
        }
    }
    i = skip_ws(bytes, i);
    if i != bytes.len() {
        return Err("malformed JSON: unexpected trailing data after the object".to_string());
    }
    sql.ok_or_else(|| "request body is missing the \"sql\" field".to_string())
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while let Some(byte) = bytes.get(i) {
        if matches!(byte, b' ' | b'\t' | b'\r' | b'\n') {
            i += 1;
        } else {
            break;
        }
    }
    i
}

fn parse_json_string(src: &str, start: usize) -> Result<(String, usize), String> {
    let bytes = src.as_bytes();
    if bytes.get(start) != Some(&b'"') {
        return Err("malformed JSON: expected a string".to_string());
    }
    let mut i = start + 1;
    let mut out = String::new();
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Ok((out, i + 1)),
            b'\\' => {
                i += 1;
                let escape = *bytes.get(i).ok_or_else(|| "malformed JSON: dangling escape".to_string())?;
                i += 1;
                match escape {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = parse_hex4(bytes, i)?;
                        i += 4;
                        if (0xD800..0xDC00).contains(&code) {
                            // High surrogate: must be followed by a low surrogate.
                            if bytes.get(i) == Some(&b'\\') && bytes.get(i + 1) == Some(&b'u') {
                                let low = parse_hex4(bytes, i + 2)?;
                                if (0xDC00..0xE000).contains(&low) {
                                    i += 6;
                                    let combined =
                                        0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                                    out.push(char::from_u32(combined).unwrap_or('\u{FFFD}'));
                                } else {
                                    out.push('\u{FFFD}');
                                }
                            } else {
                                out.push('\u{FFFD}');
                            }
                        } else {
                            out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                        }
                    }
                    _ => return Err("malformed JSON: unknown escape sequence".to_string()),
                }
            }
            byte if byte < 0x20 => {
                return Err("malformed JSON: unescaped control character in string".to_string());
            }
            _ => {
                let ch = src[i..].chars().next().ok_or_else(|| "malformed JSON: invalid UTF-8".to_string())?;
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    Err("malformed JSON: unterminated string".to_string())
}

fn parse_hex4(bytes: &[u8], start: usize) -> Result<u32, String> {
    let mut value: u32 = 0;
    for offset in 0..4 {
        let byte = *bytes
            .get(start + offset)
            .ok_or_else(|| "malformed JSON: truncated \\u escape".to_string())?;
        let digit = hex_value(byte).ok_or_else(|| "malformed JSON: invalid \\u escape".to_string())?;
        value = (value << 4) | u32::from(digit);
    }
    Ok(value)
}

fn skip_json_value(bytes: &[u8], start: usize) -> Result<usize, String> {
    let mut i = skip_ws(bytes, start);
    match bytes.get(i) {
        Some(b'"') => {
            // Decode to validate the string, then continue after its closing quote.
            let mut j = i + 1;
            while j < bytes.len() {
                match bytes[j] {
                    b'\\' => j += 2,
                    b'"' => return Ok(j + 1),
                    _ => j += 1,
                }
            }
            Err("malformed JSON: unterminated string".to_string())
        }
        Some(b'{') | Some(b'[') => {
            let mut depth = 0usize;
            while i < bytes.len() {
                match bytes[i] {
                    b'"' => {
                        let mut j = i + 1;
                        while j < bytes.len() {
                            match bytes[j] {
                                b'\\' => j += 2,
                                b'"' => break,
                                _ => j += 1,
                            }
                        }
                        i = j + 1;
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Ok(i + 1);
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            Err("malformed JSON: unterminated object or array".to_string())
        }
        Some(_) => {
            while i < bytes.len()
                && !matches!(bytes[i], b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n')
            {
                i += 1;
            }
            Ok(i)
        }
        None => Err("malformed JSON: unexpected end of input".to_string()),
    }
}


fn handle_request(
    stream: &mut TcpStream,
    request: &Request,
    db: &Arc<Mutex<Database>>,
    web_root: Option<&Path>,
    policy: &Policy,
) -> io::Result<()> {
    let (raw_path, _query) = split_target(&request.target);
    let decoded_path = match percent_decode(raw_path) {
        Some(path) => path,
        None => {
            let body = error_json(
                "BAD_REQUEST",
                "invalid percent-encoding in request path",
                None,
                None,
            );
            return write_response(stream, 400, Some(JSON_CT), body.as_bytes(), &[], None);
        }
    };
    let is_api = decoded_path == "/api" || decoded_path.starts_with("/api/");

    // API access rules. Browsers attach `Origin` to every cross-origin request,
    // including "simple" text/plain POSTs that never issue a preflight, so an
    // unlisted origin is refused outright instead of merely being denied CORS
    // headers: dropping the header alone would still let a hostile page mutate
    // the database through a blind write.
    let mut cors: Option<&str> = None;
    if is_api {
        if let Some(origin) = request.header("origin") {
            if !policy.origin_allowed(origin) {
                let body = error_json(
                    "FORBIDDEN_ORIGIN",
                    "cross-origin access to the API is not allowed",
                    None,
                    None,
                );
                return write_response(stream, 403, Some(JSON_CT), body.as_bytes(), &[], None);
            }
            cors = Some(origin);
        }
        // A CORS preflight never carries credentials: browsers omit
        // `Authorization` and `x-datacian-token` from `OPTIONS`. Requiring a
        // token there would make `--token` unusable from any cross-origin UI,
        // so the preflight is answered before the token check runs.
        if request.method != "OPTIONS" && !policy.authorizes(request) {
            let body = error_json("UNAUTHORIZED", "missing or invalid API token", None, None);
            return write_response(stream, 401, Some(JSON_CT), body.as_bytes(), &[], None);
        }
    }

    if request.method == "OPTIONS" {
        let allow_headers = if policy.token.is_some() {
            "content-type, x-datacian-token"
        } else {
            "content-type"
        };
        return write_response(
            stream,
            204,
            None,
            &[],
            &[
                ("Access-Control-Allow-Methods", "GET, POST, OPTIONS"),
                ("Access-Control-Allow-Headers", allow_headers),
            ],
            cors,
        );
    }

    if !decoded_path.starts_with('/') {
        let body = error_json("BAD_REQUEST", "request target must start with /", None, None);
        return write_response(stream, 400, Some(JSON_CT), body.as_bytes(), &[], cors);
    }

    if let Some(route) = classify_api(&decoded_path) {
        return match route {
            ApiRoute::Query => {
                if request.method != "POST" {
                    return method_not_allowed(stream, "POST, OPTIONS", cors);
                }
                handle_query(stream, request, db, policy)
            }
            ApiRoute::Schema => {
                if request.method != "GET" {
                    return method_not_allowed(stream, "GET, OPTIONS", cors);
                }
                handle_schema(stream, db, cors)
            }
            ApiRoute::Health => {
                if request.method != "GET" {
                    return method_not_allowed(stream, "GET, OPTIONS", cors);
                }
                let body = health_json();
                write_response(stream, 200, Some(JSON_CT), body.as_bytes(), &[], cors)
            }
            ApiRoute::Functions => {
                if request.method != "GET" {
                    return method_not_allowed(stream, "GET, OPTIONS", cors);
                }
                let body = functions_json();
                write_response(stream, 200, Some(JSON_CT), body.as_bytes(), &[], cors)
            }
        };
    }

    if is_api {
        let body = error_json("NOT_FOUND", "unknown API endpoint", None, None);
        return write_response(stream, 404, Some(JSON_CT), body.as_bytes(), &[], cors);
    }

    if request.method != "GET" {
        return method_not_allowed(stream, "GET, OPTIONS", None);
    }

    let root = match web_root {
        Some(root) => root,
        None => return write_plain(stream, 404, "Not Found"),
    };
    match resolve_static(root, &decoded_path) {
        StaticResolution::Forbidden => write_plain(stream, 403, "Forbidden"),
        StaticResolution::NotFound => write_plain(stream, 404, "Not Found"),
        StaticResolution::File(path) => match fs::read(&path) {
            Ok(bytes) => write_response(stream, 200, Some(mime_for_path(&path)), &bytes, &[], None),
            Err(_) => write_plain(stream, 404, "Not Found"),
        },
    }
}

fn handle_query(
    stream: &mut TcpStream,
    request: &Request,
    db: &Arc<Mutex<Database>>,
    policy: &Policy,
) -> io::Result<()> {
    // `handle_request` already refused unlisted origins; echo only an allowed one.
    let cors = request
        .header("origin")
        .filter(|origin| policy.origin_allowed(origin));
    let body_text = match std::str::from_utf8(&request.body) {
        Ok(text) => text,
        Err(_) => {
            let body = error_json(
                "BAD_REQUEST",
                "request body must be valid UTF-8 JSON",
                None,
                None,
            );
            return write_response(stream, 400, Some(JSON_CT), body.as_bytes(), &[], cors);
        }
    };
    let sql = match parse_query_body(body_text) {
        Ok(sql) => sql,
        Err(message) => {
            let body = error_json("BAD_REQUEST", &message, None, None);
            return write_response(stream, 400, Some(JSON_CT), body.as_bytes(), &[], cors);
        }
    };

    let outcome = {
        let mut guard = db.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        run_request_sql(&mut guard, &sql)
    };

    match outcome {
        Ok(results) => {
            let mut parts = Vec::with_capacity(results.len());
            for result in &results {
                parts.push(result.to_json());
            }
            let body = format!(
                "{{\"ok\":true,\"engine\":\"native\",\"results\":[{}]}}",
                parts.join(",")
            );
            write_response(stream, 200, Some(JSON_CT), body.as_bytes(), &[], cors)
        }
        Err(error) => {
            let status = status_for_error(&error);
            let (line, column) = extract_position(error.message());
            let body = error_json(error.code(), error.message(), line, column);
            write_response(stream, status, Some(JSON_CT), body.as_bytes(), &[], cors)
        }
    }
}

/// Runs one `/api/query` script as a self-contained transaction boundary.
///
/// Every request shares one `Database`, so a script that ends with a
/// transaction still open would hand that transaction to the next client: its
/// statements would join the bracket, and a later `COMMIT` or `ROLLBACK` from
/// someone else would publish or discard them. The request therefore clears
/// any open transaction first, and refuses a script that leaves one open so
/// the caller learns its `BEGIN` never reached disk.
fn run_request_sql(db: &mut Database, sql: &str) -> DbResult<Vec<QueryResult>> {
    if db.in_transaction() {
        db.rollback()?;
        db.journal_control("ROLLBACK;")?;
    }
    let outcome = crate::run_sql(db, sql);
    if db.in_transaction() {
        db.rollback()?;
        db.journal_control("ROLLBACK;")?;
        return Err(DbError::Semantic(
            "transaction left open: end the script with COMMIT or ROLLBACK".to_string(),
        ));
    }
    outcome
}

fn handle_schema(
    stream: &mut TcpStream,
    db: &Arc<Mutex<Database>>,
    cors: Option<&str>,
) -> io::Result<()> {
    let body = {
        let guard = db.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        schema_json(&guard)
    };
    write_response(stream, 200, Some(JSON_CT), body.as_bytes(), &[], cors)
}

fn method_not_allowed(
    stream: &mut TcpStream,
    allow: &str,
    cors: Option<&str>,
) -> io::Result<()> {
    let body = error_json(
        "METHOD_NOT_ALLOWED",
        "method not allowed for this endpoint",
        None,
        None,
    );
    write_response(
        stream,
        405,
        Some(JSON_CT),
        body.as_bytes(),
        &[("Allow", allow)],
        cors,
    )
}

fn status_for_error(error: &DbError) -> u16 {
    match error {
        DbError::Lex(_)
        | DbError::Parse(_)
        | DbError::Semantic(_)
        | DbError::NotFound(_)
        | DbError::Constraint(_) => 400,
        DbError::Io(_) | DbError::Unsupported(_) => 500,
    }
}

fn schema_json(db: &Database) -> String {
    let mut tables: Vec<&Table> = db.tables_sorted();
    tables.sort_by(|a, b| {
        a.schema
            .name
            .to_ascii_lowercase()
            .cmp(&b.schema.name.to_ascii_lowercase())
            .then_with(|| a.schema.name.cmp(&b.schema.name))
    });

    let mut table_parts: Vec<String> = Vec::with_capacity(tables.len());
    for table in tables {
        let mut column_parts: Vec<String> = Vec::with_capacity(table.schema.columns.len());
        for column in &table.schema.columns {
            let default_json = match &column.default {
                Some(value) => value_to_json(value),
                None => "null".to_string(),
            };
            column_parts.push(format!(
                "{{\"name\":\"{}\",\"data_type\":\"{}\",\"nullable\":{},\"primary_key\":{},\"unique\":{},\"default\":{}}}",
                json_escape(&column.name),
                json_escape(column.data_type.name()),
                column.nullable,
                column.primary_key,
                column.unique,
                default_json
            ));
        }

        let mut indexes: Vec<&Index> = table.indexes.values().collect();
        indexes.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.name.cmp(&b.name))
        });
        let index_parts: Vec<String> = indexes
            .iter()
            .map(|index| {
                format!(
                    "{{\"name\":\"{}\",\"column\":\"{}\",\"unique\":{}}}",
                    json_escape(&index.name),
                    json_escape(&index.column),
                    index.unique
                )
            })
            .collect();

        table_parts.push(format!(
            "{{\"name\":\"{}\",\"row_count\":{},\"columns\":[{}],\"indexes\":[{}]}}",
            json_escape(&table.schema.name),
            table.row_count(),
            column_parts.join(","),
            index_parts.join(",")
        ));
    }

    format!(
        "{{\"ok\":true,\"version\":\"{}\",\"tables\":[{}]}}",
        json_escape(crate::VERSION),
        table_parts.join(",")
    )
}

fn health_json() -> String {
    format!(
        "{{\"ok\":true,\"engine\":\"datacian\",\"version\":\"{}\",\"runtime\":\"native\"}}",
        json_escape(crate::VERSION)
    )
}

fn functions_json() -> String {
    let catalog = crate::functions::catalog();
    let entries: Vec<String> = catalog
        .iter()
        .map(|function| {
            let kind = if crate::functions::is_aggregate(&function.name) {
                "aggregate"
            } else {
                "scalar"
            };
            format!(
                "{{\"name\":\"{}\",\"kind\":\"{}\",\"signature\":\"{}\",\"description\":\"{}\"}}",
                json_escape(&function.name),
                kind,
                json_escape(&function.signature),
                json_escape(&function.description)
            )
        })
        .collect();
    format!(
        "{{\"ok\":true,\"functions\":[{}]}}",
        entries.join(",")
    )
}

fn error_json(code: &str, message: &str, line: Option<u32>, column: Option<u32>) -> String {
    format!(
        "{{\"ok\":false,\"engine\":\"native\",\"error\":{{\"code\":\"{}\",\"message\":\"{}\",\"line\":{},\"column\":{}}}}}",
        json_escape(code),
        json_escape(message),
        option_u32_json(line),
        option_u32_json(column)
    )
}

fn option_u32_json(value: Option<u32>) -> String {
    match value {
        Some(n) => n.to_string(),
        None => "null".to_string(),
    }
}

fn extract_position(message: &str) -> (Option<u32>, Option<u32>) {
    (
        find_keyword_number(message, "line"),
        find_keyword_number(message, "column"),
    )
}

fn find_keyword_number(message: &str, keyword: &str) -> Option<u32> {
    let lower = message.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut search_from = 0usize;
    loop {
        let rest = match lower.get(search_from..) {
            Some(rest) if !rest.is_empty() => rest,
            _ => return None,
        };
        let rel = match rest.find(keyword) {
            Some(idx) => idx,
            None => return None,
        };
        let start = search_from + rel;
        let end = start + keyword.len();
        let boundary_before = start == 0
            || !bytes
                .get(start - 1)
                .map_or(false, |b| b.is_ascii_alphanumeric());
        if boundary_before {
            let mut i = end;
            while let Some(b) = bytes.get(i) {
                if *b == b' ' || *b == b'\t' || *b == b':' || *b == b'=' {
                    i += 1;
                } else {
                    break;
                }
            }
            let digits_start = i;
            while bytes.get(i).map_or(false, |b| b.is_ascii_digit()) {
                i += 1;
            }
            if i > digits_start {
                if let Some(digits) = lower.get(digits_start..i) {
                    if let Ok(value) = digits.parse::<u32>() {
                        return Some(value);
                    }
                }
            }
        }
        search_from = end;
    }
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: Option<&str>,
    body: &[u8],
    extra_headers: &[(&str, &str)],
    cors: Option<&str>,
) -> io::Result<()> {
    let mut head = String::new();
    head.push_str(&format!(
        "HTTP/1.1 {} {}\r\n",
        status,
        reason_phrase(status)
    ));
    // Only an Origin that matched the configured allowlist is ever echoed back.
    if let Some(origin) = cors {
        head.push_str(&format!("Access-Control-Allow-Origin: {}\r\n", origin));
        head.push_str("Vary: Origin\r\n");
    }
    if let Some(ct) = content_type {
        head.push_str(&format!("Content-Type: {}\r\n", ct));
    }
    if status != 204 {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    for (name, value) in extra_headers {
        head.push_str(&format!("{}: {}\r\n", name, value));
    }
    head.push_str("Connection: close\r\n\r\n");
    stream.write_all(head.as_bytes())?;
    if !body.is_empty() {
        stream.write_all(body)?;
    }
    stream.flush()
}

fn write_plain(stream: &mut TcpStream, status: u16, text: &str) -> io::Result<()> {
    let mut body = text.as_bytes().to_vec();
    body.push(b'\n');
    write_response(
        stream,
        status,
        Some("text/plain; charset=utf-8"),
        &body,
        &[],
        None,
    )
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        _ => "Internal Server Error",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request_with_headers(headers: &[(&str, &str)]) -> Request {
        Request {
            method: "GET".to_string(),
            target: "/api/health".to_string(),
            body: Vec::new(),
            headers: headers
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
        }
    }

    #[test]
    fn api_token_parses_bearer_headers_without_slicing_bytes() {
        let request = request_with_headers(&[("authorization", "Bearer secret")]);
        assert_eq!(request.api_token().as_deref(), Some("secret"));

        let request = request_with_headers(&[("authorization", "bearer   padded  ")]);
        assert_eq!(request.api_token().as_deref(), Some("padded"));

        let request = request_with_headers(&[("authorization", "Bearer\ttabbed")]);
        assert_eq!(request.api_token().as_deref(), Some("tabbed"));

        // Multi-byte UTF-8 at byte 7 used to panic in the old byte slice.
        let request = request_with_headers(&[("authorization", "123456\u{e9}")]);
        assert_eq!(request.api_token(), None);

        let request = request_with_headers(&[("authorization", "Bearer s\u{e9}cret")]);
        assert_eq!(request.api_token().as_deref(), Some("s\u{e9}cret"));

        let request = request_with_headers(&[("authorization", "Basic abc")]);
        assert_eq!(request.api_token(), None);

        let request = request_with_headers(&[("authorization", "Bearer")]);
        assert_eq!(request.api_token(), None);

        let request = request_with_headers(&[
            ("authorization", "Bearer ignored"),
            ("x-datacian-token", "header-wins"),
        ]);
        assert_eq!(request.api_token().as_deref(), Some("header-wins"));
    }

    #[test]
    fn request_boundary_refuses_a_transaction_left_open() {
        let mut db = Database::new();
        let err = run_request_sql(&mut db, "BEGIN;")
            .expect_err("a script that leaves a transaction open must be refused");
        assert!(matches!(err, DbError::Semantic(_)));
        assert!(!db.in_transaction(), "the request must not leave a transaction behind");

        let results = run_request_sql(&mut db, "BEGIN; COMMIT;").expect("closed transaction");
        assert_eq!(results.len(), 2);
        assert!(!db.in_transaction());
    }
}
