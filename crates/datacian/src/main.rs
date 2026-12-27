//! `datacian` binary: starts the HTTP API / static file server.

use std::path::PathBuf;
use std::process::ExitCode;

use datacian::server::{serve, ServerConfig};
use datacian::VERSION;

const USAGE: &str = "\
datacian - embeddable Rust database with the Datacql query language

USAGE:
    datacian [OPTIONS]

OPTIONS:
    --addr <HOST>        Bind address (default 127.0.0.1)
    --port <PORT>        Bind port (default 8787)
    --data <PATH>        Journal file to persist and replay (default: in-memory)
    --web-root <DIR>     Directory of built UI assets to serve (default: ./dist)
    --no-web             API only, never serve static assets
    --allow-origin <URL> Allow cross-origin API calls from URL (repeatable; default: none)
    --token <SECRET>     Require x-datacian-token (or Bearer) on /api/* (default: off)
    -h, --help           Show this help
    -V, --version        Show version
";

fn main() -> ExitCode {
    let mut host = String::from("127.0.0.1");
    let mut port: u16 = 8787;
    let mut data: Option<PathBuf> = None;
    let mut web: Option<PathBuf> = Some(PathBuf::from("dist"));
    let mut allowed_origins: Vec<String> = Vec::new();
    let mut token: Option<String> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{}", USAGE);
                return ExitCode::SUCCESS;
            }
            "-V" | "--version" => {
                println!("datacian {}", VERSION);
                return ExitCode::SUCCESS;
            }
            "--addr" => match args.next() {
                Some(v) => host = v,
                None => return fail("--addr requires a value"),
            },
            "--port" => match args.next().and_then(|v| v.parse::<u16>().ok()) {
                Some(v) => port = v,
                None => return fail("--port requires a number between 0 and 65535"),
            },
            "--data" => match args.next() {
                Some(v) => data = Some(PathBuf::from(v)),
                None => return fail("--data requires a path"),
            },
            "--web-root" => match args.next() {
                Some(v) => web = Some(PathBuf::from(v)),
                None => return fail("--web-root requires a directory"),
            },
            "--no-web" => web = None,
            "--allow-origin" => match args.next() {
                Some(v) if v.trim().is_empty() => return fail("--allow-origin requires an origin"),
                Some(v) => allowed_origins.push(v.trim().trim_end_matches('/').to_string()),
                None => return fail("--allow-origin requires an origin"),
            },
            "--token" => match args.next() {
                Some(v) if v.trim().is_empty() => return fail("--token requires a value"),
                Some(v) => token = Some(v.trim().to_string()),
                None => return fail("--token requires a value"),
            },
            other => return fail(&format!("unknown argument: {}", other)),
        }
    }

    let config = ServerConfig {
        addr: format!("{}:{}", host, port),
        data_path: data,
        web_root: web,
        allowed_origins,
        token,
    };

    match serve(config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => fail(&err.to_string()),
    }
}

fn fail(message: &str) -> ExitCode {
    eprintln!("datacian: {}", message);
    ExitCode::from(2)
}
