//! A small journal of the last filesystem operations, so Ctrl+Z works.
//!
//! Every mutating action in `actions`, `transfer` and `archive` pushes an entry
//! here. The journal lives in `$XDG_STATE_HOME/finder-linux/undo.json`, so undo
//! still works after a restart and across windows.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const MAX_ENTRIES: usize = 30;

static LOCK: Mutex<()> = Mutex::new(());

static OVERRIDE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Depth of "do not record this" — undo itself uses it so that reversing an
/// operation never journals the reversal.
static SUPPRESS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn suppressed() -> bool {
    SUPPRESS.load(std::sync::atomic::Ordering::Relaxed) > 0
}

/// Point the journal at another file. Only the tests use this.
pub fn set_journal(path: impl Into<PathBuf>) {
    let mut guard = OVERRIDE.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(path.into());
}

/// Test helper: a private journal plus a lock, so tests that inspect the
/// journal (and the worker threads they spawn) do not see each other.
#[cfg(test)]
pub fn isolate(tag: &str) -> std::sync::MutexGuard<'static, ()> {
    static TEST_LOCK: Mutex<()> = Mutex::new(());
    let guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = std::env::temp_dir().join(format!("finder-undo-{}-{}.json", tag, std::process::id()));
    let _ = fs::remove_file(&path);
    set_journal(path);
    guard
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "op")]
pub enum UndoOp {
    /// Paths this action created: delete them to undo.
    Create { paths: Vec<String> },
    /// Moves: (where the item is now, where it came from).
    Move { pairs: Vec<(String, String)> },
    /// Renames: (current name, previous name).
    Rename { pairs: Vec<(String, String)> },
    /// Items sent to the trash, by their original paths.
    Trash { paths: Vec<String> },
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct UndoEntry {
    pub id: u64,
    /// Human description, e.g. "Copy 3 items to “docs”".
    pub label: String,
    pub at: i64,
    pub op: UndoOp,
}

fn journal_path() -> PathBuf {
    if let Some(p) = OVERRIDE.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return p;
    }
    let base = std::env::var("XDG_STATE_HOME")
        .ok()
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".local/state")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    let dir = base.join("finder-linux");
    let _ = fs::create_dir_all(&dir);
    dir.join("undo.json")
}

fn read() -> Vec<UndoEntry> {
    fs::read_to_string(journal_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn write(entries: &[UndoEntry]) {
    if let Ok(json) = serde_json::to_string_pretty(entries) {
        let _ = fs::write(journal_path(), json);
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Record an operation. No-op when there is nothing to undo.
pub fn push(label: impl Into<String>, op: UndoOp) {
    let empty = match &op {
        UndoOp::Create { paths } => paths.is_empty(),
        UndoOp::Move { pairs } => pairs.is_empty(),
        UndoOp::Rename { pairs } => pairs.is_empty(),
        UndoOp::Trash { paths } => paths.is_empty(),
    };
    if empty || suppressed() {
        return;
    }
    let _guard = LOCK.lock();
    let mut entries = read();
    let id = entries.last().map(|e| e.id + 1).unwrap_or(1);
    entries.push(UndoEntry {
        id,
        label: label.into(),
        at: now_ms(),
        op,
    });
    if entries.len() > MAX_ENTRIES {
        let drop = entries.len() - MAX_ENTRIES;
        entries.drain(..drop);
    }
    write(&entries);
}

/// What a Ctrl+Z would undo, if anything.
pub fn peek() -> Option<UndoEntry> {
    read().last().cloned()
}

pub fn clear() {
    let _guard = LOCK.lock();
    write(&[]);
}

fn remove_path(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => {
            fs::remove_dir_all(path).map_err(|e| format!("{}: {}", path.display(), e))
        }
        Ok(_) => fs::remove_file(path).map_err(|e| format!("{}: {}", path.display(), e)),
        Err(_) => Ok(()), // already gone
    }
}

fn restore_from_trash(paths: &[String]) -> Result<usize, String> {
    let items = trash::os_limited::list().map_err(|e| format!("Could not read the Trash: {}", e))?;
    let mut restore = Vec::new();
    for original in paths {
        let p = PathBuf::from(original);
        let parent = p.parent().map(|x| x.to_path_buf());
        let name = p.file_name().map(|x| x.to_os_string());
        if let (Some(parent), Some(name)) = (parent, name) {
            if let Some(item) = items
                .iter()
                .find(|i| i.original_parent == parent && i.name == name)
            {
                restore.push(item.clone());
            }
        }
    }
    if restore.is_empty() {
        return Err("Those items are no longer in the Trash.".to_string());
    }
    let n = restore.len();
    trash::os_limited::restore_all(restore)
        .map_err(|e| format!("Could not restore from the Trash: {}", e))?;
    Ok(n)
}

/// Undo the most recent operation. Returns the label of what was undone.
pub fn undo_last() -> Result<String, String> {
    let _guard = LOCK.lock();
    SUPPRESS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let outcome = undo_entry();
    SUPPRESS.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    outcome
}

fn undo_entry() -> Result<String, String> {
    let mut entries = read();
    let Some(entry) = entries.pop() else {
        return Err("Nothing to undo.".to_string());
    };
    let result = match &entry.op {
        UndoOp::Create { paths } => {
            for p in paths {
                remove_path(Path::new(p))?;
            }
            Ok(())
        }
        UndoOp::Move { pairs } => {
            for (current, original) in pairs {
                let from = Path::new(current);
                if !from.exists() {
                    continue;
                }
                if let Some(parent) = Path::new(original).parent() {
                    let _ = fs::create_dir_all(parent);
                }
                fs::rename(from, original)
                    .or_else(|_| crate::actions::copy_paths(&[current.clone()], &parent_of(original))
                        .map(|_| ()))
                    .map_err(|e| format!("Could not undo the move: {}", e))?;
            }
            Ok(())
        }
        UndoOp::Rename { pairs } => {
            for (current, original) in pairs {
                let from = Path::new(current);
                if from.exists() && !Path::new(original).exists() {
                    fs::rename(from, original)
                        .map_err(|e| format!("Could not undo the rename: {}", e))?;
                }
            }
            Ok(())
        }
        UndoOp::Trash { paths } => restore_from_trash(paths).map(|_| ()),
    };

    match result {
        Ok(()) => {
            write(&entries);
            Ok(entry.label)
        }
        Err(e) => {
            // Keep the entry so the user can retry after fixing the cause.
            entries.push(entry);
            write(&entries);
            Err(e)
        }
    }
}

fn parent_of(path: &str) -> String {
    Path::new(path)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "/".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn isolated(tag: &str) -> std::sync::MutexGuard<'static, ()> {
        crate::undo::isolate(tag)
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("finder-undo-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn undoes_creates_renames_and_moves() {
        let _iso = isolated("basic");
        clear();
        let dir = scratch("basic");
        let a = dir.join("a.txt");
        fs::write(&a, b"x").unwrap();

        // create -> undo removes it
        push("copy", UndoOp::Create { paths: vec![a.display().to_string()] });
        assert_eq!(undo_last().unwrap(), "copy");
        assert!(!a.exists());

        // rename -> undo restores the old name
        let b = dir.join("b.txt");
        fs::write(&a, b"y").unwrap();
        fs::rename(&a, &b).unwrap();
        push("rename", UndoOp::Rename {
            pairs: vec![(b.display().to_string(), a.display().to_string())],
        });
        undo_last().unwrap();
        assert!(a.exists() && !b.exists());

        // move -> undo moves it back
        let sub = dir.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let moved = sub.join("a.txt");
        fs::rename(&a, &moved).unwrap();
        push("move", UndoOp::Move {
            pairs: vec![(moved.display().to_string(), a.display().to_string())],
        });
        undo_last().unwrap();
        assert!(a.exists() && !moved.exists());
        let _ = fs::remove_dir_all(&dir);
        clear();
    }

    #[test]
    fn reports_empty_journal_and_keeps_order() {
        let _iso = isolated("order");
        clear();
        assert!(undo_last().is_err());
        push("first", UndoOp::Create { paths: vec!["/tmp/nope-1".into()] });
        push("second", UndoOp::Create { paths: vec!["/tmp/nope-2".into()] });
        assert_eq!(peek().unwrap().label, "second");
        assert_eq!(undo_last().unwrap(), "second");
        assert_eq!(peek().unwrap().label, "first");
        clear();
    }
}
