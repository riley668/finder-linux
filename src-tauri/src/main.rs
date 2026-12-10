#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Tauri shell for finder-linux.
//!
//! Every command below is a thin wrapper over `finder_core`, the same crate the
//! browser dev bridge uses, so the desktop window and the browser preview behave
//! identically.

use finder_core::{
    actions, apps, archive, clipboard, listing,
    model::{DirListing, Entry, InfoReport, RecentFile, Volume},
    preview, rename, store, transfer, undo, volumes,
};
use serde_json::Value;
use std::sync::OnceLock;
use std::time::Instant;

/// Start-up timing, written to stderr only when `FINDER_TIMING=1` is set.
fn mark(label: &str) {
    static START: OnceLock<Instant> = OnceLock::new();
    if std::env::var("FINDER_TIMING").as_deref() != Ok("1") {
        return;
    }
    let start = START.get_or_init(Instant::now);
    eprintln!("[timing] {:>8.1} ms  {}", start.elapsed().as_secs_f64() * 1000.0, label);
}

#[tauri::command]
fn bootstrap() -> Value {
    mark("bootstrap: asked");
    // The first argument is the folder to open (the desktop entry passes `%U`,
    // so double-clicking a folder in another app lands on that folder).
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = finder_core::bootstrap::bootstrap_with("tauri", &args);
    mark("bootstrap: answered");
    out
}

#[tauri::command]
fn list_dir(path: String) -> Result<DirListing, String> {
    mark("list_dir: asked");
    let out = listing::list_dir(&path);
    mark("list_dir: answered");
    out
}

#[tauri::command]
fn search_in(root: String, query: String, limit: Option<usize>) -> Result<Vec<Entry>, String> {
    listing::search(&root, &query, limit.unwrap_or(400))
}

#[tauri::command]
fn get_info(path: String) -> Result<InfoReport, String> {
    let key = listing::resolve(&path).to_string_lossy().to_string();
    let tags = store::all_tags().get(&key).cloned().unwrap_or_default();
    preview::info(&path, tags)
}

#[tauri::command]
fn read_preview(path: String) -> Result<Value, String> {
    preview::payload(&path)
}

#[tauri::command]
fn read_text_cmd(path: String, max: Option<usize>) -> Result<String, String> {
    preview::read_text(&path, max.unwrap_or(400 * 1024))
}

#[tauri::command]
fn volumes_cmd() -> Vec<Volume> {
    volumes::volumes()
}

#[tauri::command]
fn tags_cmd() -> std::collections::BTreeMap<String, Vec<String>> {
    store::all_tags()
}

#[tauri::command]
fn recent_cmd() -> Vec<RecentFile> {
    store::recent_files(24)
}

#[tauri::command]
fn set_tag_cmd(
    path: String,
    tag: String,
    add: bool,
) -> Result<std::collections::BTreeMap<String, Vec<String>>, String> {
    store::set_tag(&path, &tag, add).map(|s| s.tags)
}

#[tauri::command]
fn create_dir_cmd(parent: String, name: String) -> Result<String, String> {
    actions::create_dir(&parent, &name)
}

#[tauri::command]
fn rename_cmd(path: String, name: String) -> Result<String, String> {
    actions::rename(&path, &name)
}

#[tauri::command]
fn copy_entries(paths: Vec<String>, dest: String) -> Result<Vec<String>, String> {
    actions::copy_paths(&paths, &dest)
}

#[tauri::command]
fn move_entries(paths: Vec<String>, dest: String) -> Result<Vec<String>, String> {
    actions::move_paths(&paths, &dest)
}

#[tauri::command]
fn trash_entries(paths: Vec<String>) -> Result<usize, String> {
    actions::trash_paths(&paths)
}

#[tauri::command]
fn delete_entries(paths: Vec<String>) -> Result<usize, String> {
    actions::delete_paths(&paths)
}

#[tauri::command]
fn duplicate_entry(path: String) -> Result<String, String> {
    actions::duplicate_path(&path)
}

#[tauri::command]
fn empty_trash_cmd() -> Result<usize, String> {
    actions::empty_trash()
}

#[tauri::command]
fn eject_cmd(path: String) -> Result<bool, String> {
    actions::eject_volume(&path).map(|_| true)
}

/// Mount a USB stick, SD card or phone; returns the folder it appears at.
#[tauri::command]
fn mount_volume_cmd(target: String) -> Result<String, String> {
    volumes::mount(&target)
}

#[tauri::command]
fn unmount_volume_cmd(target: String) -> Result<(), String> {
    volumes::unmount(&target)
}

#[tauri::command]
fn conflicts_cmd(body: Value) -> Vec<String> {
    let names: Vec<String> = body
        .get("names")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let dest = body.get("dest").and_then(|v| v.as_str()).unwrap_or_default();
    transfer::conflicts(&names, dest)
}

/// Start a background copy/move; the window then polls `job_status`.
#[tauri::command]
fn transfer_cmd(
    kind: String,
    paths: Vec<String>,
    dest: String,
    mode: String,
) -> Result<String, String> {
    let kind = if kind == "move" {
        transfer::JobKind::Move
    } else {
        transfer::JobKind::Copy
    };
    let mode = match mode.as_str() {
        "replace" => transfer::ConflictMode::Replace,
        "skip" => transfer::ConflictMode::Skip,
        _ => transfer::ConflictMode::Rename,
    };
    transfer::start(kind, paths, dest, mode)
}

#[tauri::command]
fn job_status(id: String) -> Option<transfer::JobStatus> {
    transfer::status(&id)
}

#[tauri::command]
fn job_cancel(id: String) -> bool {
    transfer::cancel(&id)
}

#[tauri::command]
fn job_forget(id: String) {
    transfer::forget(&id)
}

#[tauri::command]
fn undo_peek() -> Option<undo::UndoEntry> {
    undo::peek()
}

#[tauri::command]
fn undo_last_cmd() -> Result<String, String> {
    undo::undo_last()
}

#[tauri::command]
fn redo_peek() -> Option<undo::UndoEntry> {
    undo::redo_peek()
}

#[tauri::command]
fn redo_last_cmd() -> Result<String, String> {
    undo::redo_last()
}

#[tauri::command]
fn rename_preview(paths: Vec<String>, rule: rename::RenameRule) -> Vec<rename::RenamePreview> {
    rename::preview(&paths, &rule)
}

#[tauri::command]
fn rename_apply(paths: Vec<String>, rule: rename::RenameRule) -> Result<Vec<(String, String)>, String> {
    rename::apply(&paths, &rule)
}

#[tauri::command]
fn compress_cmd(paths: Vec<String>, dest: String) -> Result<String, String> {
    archive::compress(&paths, &dest)
}

#[tauri::command]
fn extract_cmd(paths: Vec<String>, dest: String) -> Result<Vec<String>, String> {
    let target = if dest.is_empty() {
        let Some(first) = paths.first() else {
            return Err("Nothing to extract.".to_string());
        };
        listing::resolve(first)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default()
    } else {
        dest
    };
    let mut created = Vec::new();
    for path in &paths {
        created.extend(archive::extract(path, &target)?);
    }
    Ok(created)
}

/// Applications that can open this item, for the "Open With…" menu.
#[tauri::command]
fn apps_for_cmd(path: String) -> Vec<apps::AppEntry> {
    apps::applications_for(&path)
}

#[tauri::command]
fn open_with_cmd(path: String, app: String) -> Result<(), String> {
    apps::open_with(&path, &app)
}

#[tauri::command]
fn open_terminal_cmd(path: String) -> Result<(), String> {
    apps::open_terminal(&path)
}

/// Put the selected paths on the desktop clipboard, so a paste elsewhere (a
/// terminal, an editor) gives the path itself.
#[tauri::command]
fn copy_paths_cmd(paths: Vec<String>) -> Result<(), String> {
    clipboard::copy_paths(&paths)
}

/// Open a file in the editor (nvim in a terminal) and remember it.
#[tauri::command]
fn open_entry(path: String) -> Result<(), String> {
    let target = listing::resolve(&path);
    if target.is_dir() {
        return Err("Folders are opened inside the app.".to_string());
    }
    let _ = store::remember_opened(&path);
    apps::edit_in_terminal(&path)
}

/// Open a file with the desktop's own default application.
#[tauri::command]
fn open_default_cmd(path: String) -> Result<(), String> {
    let _ = store::remember_opened(&path);
    actions::open_with_system(&path)
}

fn main() {
    mark("process start");
    tauri::Builder::default()
        .setup(|app| {
            mark("setup: window object exists");
            // Hotplug watcher: poll the volume table and tell the UI when it
            // changes, so a plugged-in stick or phone shows up immediately.
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                use tauri::Emitter;
                // Warm the phone cache while the window is still loading, so a
                // connected phone appears in the first poll instead of the
                // second (GVfs takes ~0.5s to answer, off the UI thread).
                let _ = volumes::phone_volumes_cached();
                let mut last = String::new();
                let mut first = true;
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(if first { 1 } else { 3 }));
                    first = false;
                    let list = volumes::volumes();
                    let signature: String = list
                        .iter()
                        .map(|v| format!("{}|{}|{}|", v.id, v.mounted, v.path))
                        .collect();
                    if signature != last {
                        last = signature;
                        let _ = handle.emit("volumes://changed", &list);
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            bootstrap,
            list_dir,
            search_in,
            get_info,
            read_preview,
            read_text_cmd,
            volumes_cmd,
            tags_cmd,
            recent_cmd,
            set_tag_cmd,
            create_dir_cmd,
            rename_cmd,
            copy_entries,
            move_entries,
            trash_entries,
            delete_entries,
            duplicate_entry,
            empty_trash_cmd,
            eject_cmd,
            mount_volume_cmd,
            unmount_volume_cmd,
            open_entry,
            open_default_cmd,
            apps_for_cmd,
            open_with_cmd,
            open_terminal_cmd,
            copy_paths_cmd,
            conflicts_cmd,
            transfer_cmd,
            job_status,
            job_cancel,
            job_forget,
            undo_peek,
            undo_last_cmd,
            redo_peek,
            redo_last_cmd,
            rename_preview,
            rename_apply,
            compress_cmd,
            extract_cmd
        ])
        .run(tauri::generate_context!())
        .expect("error while running finder-linux");
}
