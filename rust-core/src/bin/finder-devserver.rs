//! Dev-only HTTP bridge.
//!
//! The Tauri window cannot be built on a machine without WebKitGTK, so this tiny
//! server exposes the very same `finder_core` functions over HTTP/1.1. Vite
//! proxies `/api/*` to it and the React frontend runs unmodified in a browser,
//! talking to the real filesystem. No extra dependencies: std only plus serde_json.
//!
//! Run: `cargo run --bin finder-devserver` (default 127.0.0.1:5184).

use finder_core::actions;
use finder_core::archive;
use finder_core::rename;
use finder_core::listing;
use finder_core::model::mime_for;
use finder_core::preview;
use finder_core::store;
use finder_core::transfer;
use finder_core::volumes;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};

const MAX_BODY: usize = 1 << 20;

fn main() {
    let port: u16 = std::env::args()
        .nth(1)
        .and_then(|p| p.parse().ok())
        .unwrap_or(5184);
    let listener = TcpListener::bind(("127.0.0.1", port)).expect("port in use");
    println!("finder dev server on http://127.0.0.1:{}", port);
    for stream in listener.incoming().flatten() {
        std::thread::spawn(|| {
            let _ = handle(stream);
        });
    }
}

struct Request {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn arg(&self, key: &str) -> Option<String> {
        self.query
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    }
    fn json_body(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
    fn str_body(&self, key: &str) -> String {
        self.json_body()
            .get(key)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_default()
    }
    fn paths_body(&self) -> Vec<String> {
        self.json_body()
            .get("paths")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    }
}

fn handle(mut stream: TcpStream) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let mut length = 0usize;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 {
            break;
        }
        let h = header.trim();
        if h.is_empty() {
            break;
        }
        if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
            length = v.trim().parse().unwrap_or(0).min(MAX_BODY);
        }
    }
    let mut body = vec![0u8; length];
    if length > 0 {
        reader.read_exact(&mut body)?;
    }
    let (path, query) = split_query(&target);
    let req = Request { method, path, query, body };

    let (status, ctype, payload) = route(&req);
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: *\r\nAccess-Control-Allow-Methods: GET,POST,OPTIONS\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        status,
        if status == 200 { "OK" } else { "Error" },
        ctype,
        payload.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&payload)?;
    stream.flush()
}

type Reply = (u16, &'static str, Vec<u8>);

fn ok(v: Value) -> Reply {
    (200, "application/json", json!({"ok": true, "data": v}).to_string().into_bytes())
}

fn err(msg: impl Into<String>) -> Reply {
    let m = msg.into();
    (200, "application/json", json!({"ok": false, "error": m}).to_string().into_bytes())
}

fn route(req: &Request) -> Reply {
    if req.method == "OPTIONS" {
        return (200, "text/plain", Vec::new());
    }
    let get = req.arg("path").unwrap_or_else(listing::home_dir);
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/api/bootstrap") => ok(finder_core::bootstrap::bootstrap("dev")),
        ("GET", "/api/list") => match listing::list_dir(&get) {
            Ok(listing) => ok(json!(listing)),
            Err(e) => err(e),
        },
        ("GET", "/api/search") => {
            let root = req.arg("root").unwrap_or_else(listing::home_dir);
            let q = req.arg("q").unwrap_or_default();
            let limit = req.arg("limit").and_then(|v| v.parse().ok()).unwrap_or(400);
            match listing::search(&root, &q, limit) {
                Ok(items) => ok(json!(items)),
                Err(e) => err(e),
            }
        }
        ("GET", "/api/info") => {
            let tags = store::all_tags()
                .get(&listing::resolve(&req.arg("path").unwrap_or_default()).to_string_lossy().to_string())
                .cloned()
                .unwrap_or_default();
            match preview::info(&get, tags) {
                Ok(i) => ok(json!(i)),
                Err(e) => err(e),
            }
        }
        ("GET", "/api/preview") => match preview::payload(&get) {
            Ok(v) => ok(v),
            Err(e) => err(e),
        },
        ("GET", "/api/raw") => raw_payload(&get),
        ("GET", "/api/text") => {
            let max = req.arg("max").and_then(|v| v.parse().ok()).unwrap_or(400 * 1024);
            match preview::read_text(&get, max) {
                Ok(t) => ok(json!(t)),
                Err(e) => err(e),
            }
        }
        ("POST", "/api/mount") => {
            match finder_core::volumes::mount(&req.str_body("target")) {
                Ok(p) => ok(json!(p)),
                Err(e) => err(e),
            }
        }
        ("POST", "/api/unmount") => {
            match finder_core::volumes::unmount(&req.str_body("target")) {
                Ok(_) => ok(json!(true)),
                Err(e) => err(e),
            }
        }
        ("POST", "/api/eject") => {
            match actions::eject_volume(&req.str_body("path")) {
                Ok(_) => ok(json!(true)),
                Err(e) => err(e),
            }
        }
        ("POST", "/api/empty-trash") => match actions::empty_trash() {
            Ok(n) => ok(json!(n)),
            Err(e) => err(e),
        },
        ("GET", "/api/tags") => ok(json!(store::all_tags())),
        ("GET", "/api/recent") => ok(json!(store::recent_files(24))),
        ("GET", "/api/volumes") => ok(json!(volumes::volumes())),
        ("POST", "/api/mkdir") => {
            match actions::create_dir(&req.str_body("parent"), &req.str_body("name")) {
                Ok(p) => ok(json!(p)),
                Err(e) => err(e),
            }
        }
        ("POST", "/api/rename") => {
            match actions::rename(&req.str_body("path"), &req.str_body("name")) {
                Ok(p) => ok(json!(p)),
                Err(e) => err(e),
            }
        }
        ("POST", "/api/copy") => match actions::copy_paths(&req.paths_body(), &req.str_body("dest")) {
            Ok(v) => ok(json!(v)),
            Err(e) => err(e),
        },
        ("POST", "/api/move") => match actions::move_paths(&req.paths_body(), &req.str_body("dest")) {
            Ok(v) => ok(json!(v)),
            Err(e) => err(e),
        },
        ("POST", "/api/trash") => match actions::trash_paths(&req.paths_body()) {
            Ok(n) => ok(json!(n)),
            Err(e) => err(e),
        },
        ("POST", "/api/delete") => match actions::delete_paths(&req.paths_body()) {
            Ok(n) => ok(json!(n)),
            Err(e) => err(e),
        },
        ("POST", "/api/duplicate") => match actions::duplicate_path(&req.str_body("path")) {
            Ok(p) => ok(json!(p)),
            Err(e) => err(e),
        },
        ("POST", "/api/tag") => {
            let add = req.json_body().get("add").and_then(|v| v.as_bool()).unwrap_or(true);
            match store::set_tag(&req.str_body("path"), &req.str_body("tag"), add) {
                Ok(t) => ok(json!(t.tags)),
                Err(e) => err(e),
            }
        }
        ("POST", "/api/conflicts") => {
            let body = req.json_body();
            let names: Vec<String> = body
                .get("names")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                .unwrap_or_default();
            ok(json!(transfer::conflicts(&names, &req.str_body("dest"))))
        }
        ("POST", "/api/transfer") => {
            let kind = match req.str_body("kind").as_str() {
                "move" => transfer::JobKind::Move,
                _ => transfer::JobKind::Copy,
            };
            let mode = match req.str_body("mode").as_str() {
                "replace" => transfer::ConflictMode::Replace,
                "skip" => transfer::ConflictMode::Skip,
                _ => transfer::ConflictMode::Rename,
            };
            match transfer::start(kind, req.paths_body(), req.str_body("dest"), mode) {
                Ok(id) => ok(json!(id)),
                Err(e) => err(e),
            }
        }
        ("GET", "/api/job") => {
            let id = req.arg("id").unwrap_or_default();
            match transfer::status(&id) {
                Some(s) => ok(json!(s)),
                None => err("That transfer is no longer running."),
            }
        }
        ("POST", "/api/job/cancel") => ok(json!(transfer::cancel(&req.str_body("id")))),
        ("POST", "/api/job/forget") => {
            transfer::forget(&req.str_body("id"));
            ok(json!(true))
        }
        ("GET", "/api/undo") => match finder_core::undo::peek() {
            Some(entry) => ok(json!({"label": entry.label, "op": entry.op})),
            None => ok(Value::Null),
        },
        ("POST", "/api/undo") => match finder_core::undo::undo_last() {
            Ok(label) => ok(json!(label)),
            Err(e) => err(e),
        },
        ("POST", "/api/rename-batch") => {
            let body = req.json_body();
            let rule: rename::RenameRule = serde_json::from_value(
                body.get("rule").cloned().unwrap_or(Value::Null),
            )
            .unwrap_or_default();
            let paths = req.paths_body();
            if body.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(true) {
                ok(json!(rename::preview(&paths, &rule)))
            } else {
                match rename::apply(&paths, &rule) {
                    Ok(done) => ok(json!(done)),
                    Err(e) => err(e),
                }
            }
        }
        ("POST", "/api/compress") => {
            match archive::compress(&req.paths_body(), &req.str_body("dest")) {
                Ok(p) => ok(json!(p)),
                Err(e) => err(e),
            }
        }
        ("POST", "/api/extract") => {
            let paths = req.paths_body();
            let dest = req
                .str_body("dest")
                .is_empty()
                .then(|| listing::resolve(&paths[0]).parent().map(|p| p.to_string_lossy().to_string()))
                .flatten()
                .unwrap_or_else(|| req.str_body("dest"));
            let mut created = Vec::new();
            for archive in &paths {
                match archive::extract(archive, &dest) {
                    Ok(mut items) => created.append(&mut items),
                    Err(e) => return err(e),
                }
            }
            ok(json!(created))
        }
        ("POST", "/api/opened") => {
            let p = req.str_body("path");
            match store::remember_opened(&p) {
                Ok(_) => {
                    let _ = actions::open_with_system(&p);
                    ok(json!(true))
                }
                Err(e) => err(e),
            }
        }
        _ => (404, "application/json", json!({"ok": false, "error": "unknown route"}).to_string().into_bytes()),
    }
}

fn raw_payload(path: &str) -> Reply {
    let p = listing::resolve(path);
    let ext = p
        .extension()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match std::fs::read(&p) {
        Ok(bytes) => {
            let ctype = mime_for(&ext);
            // Static strings only, so the lifetime works out.
            let ctype: &'static str = match ctype {
                "application/pdf" => "application/pdf",
                "video/mp4" => "video/mp4",
                "video/webm" => "video/webm",
                "video/quicktime" => "video/quicktime",
                "video/x-matroska" => "video/x-matroska",
                "audio/mpeg" => "audio/mpeg",
                "audio/wav" => "audio/wav",
                "audio/flac" => "audio/flac",
                "audio/mp4" => "audio/mp4",
                "audio/ogg" => "audio/ogg",
                "image/png" => "image/png",
                "image/jpeg" => "image/jpeg",
                "image/gif" => "image/gif",
                "image/webp" => "image/webp",
                "image/avif" => "image/avif",
                "image/bmp" => "image/bmp",
                "image/x-icon" => "image/x-icon",
                "image/svg+xml" => "image/svg+xml",
                _ => "application/octet-stream",
            };
            (200, ctype, bytes)
        }
        Err(e) => (
            404,
            "text/plain",
            format!("can't read: {}", e).into_bytes(),
        ),
    }
}

fn split_query(target: &str) -> (String, Vec<(String, String)>) {
    let (path, rest) = target.split_once('?').unwrap_or((target, ""));
    let mut query = Vec::new();
    for pair in rest.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        query.push((url_decode(k), url_decode(v)));
    }
    (path.to_string(), query)
}

fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
                out.push(bytes[i]);
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}
