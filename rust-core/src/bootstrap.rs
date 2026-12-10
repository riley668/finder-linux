//! One startup payload for both front ends: where the user lives, what volumes
//! are mounted, which tags exist and which files were opened recently.

use crate::listing::{home_dir, resolve};
use crate::store;
use crate::volumes;
use serde_json::{json, Map, Value};
use std::path::Path;

pub fn bootstrap(mode: &str) -> Value {
    let home = home_dir();
    let mut dirs = Map::new();
    for (key, sub) in [
        ("home", ""),
        ("desktop", "Desktop"),
        ("documents", "Documents"),
        ("downloads", "Downloads"),
        ("pictures", "Pictures"),
        ("music", "Music"),
        ("videos", "Videos"),
        ("public", "Public"),
        ("templates", "Templates"),
    ] {
        let p = if sub.is_empty() {
            home.clone()
        } else {
            format!("{}/{}", home, sub)
        };
        if sub.is_empty() || Path::new(&p).is_dir() {
            dirs.insert(key.to_string(), json!(p));
        }
    }
    for candidate in [
        format!("{}/Applications", home),
        "/usr/share/applications".to_string(),
        "/var/lib/flatpak/exports/share/applications".to_string(),
    ] {
        if Path::new(&candidate).is_dir() {
            dirs.insert("applications".to_string(), json!(candidate));
            break;
        }
    }

    let hostname = std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::fs::read_to_string("/proc/sys/kernel/hostname").ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "linux".to_string());

    let user = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "user".to_string());

    json!({
        "home": home,
        "dirs": dirs,
        "hostname": hostname,
        "user": user,
        "volumes": volumes::volumes(),
        "tags": store::all_tags(),
        "recent": store::recent_files(24),
        "cwd": resolve(&home).to_string_lossy(),
        "mode": mode,
    })
}
