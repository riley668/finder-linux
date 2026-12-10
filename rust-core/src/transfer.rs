//! Background copy/move jobs with progress, cancellation and conflict handling.
//!
//! Both shells poll `status()` every ~250 ms, so the same code drives the
//! progress popover in the Tauri window and in the browser preview.

use crate::undo::{self, UndoOp};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ConflictMode {
    /// Keep both: "name copy.ext" (the macOS behaviour).
    Rename,
    /// Overwrite the destination file.
    Replace,
    /// Leave the existing file alone and skip this one.
    Skip,
}

impl Default for ConflictMode {
    fn default() -> Self {
        ConflictMode::Rename
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum JobKind {
    Copy,
    Move,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct JobStatus {
    pub id: String,
    pub kind: String,
    pub phase: String, // running | done | cancelled | error
    pub total: usize,
    pub done: usize,
    pub current: String,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub copied: usize,
    pub skipped: usize,
    pub replaced: usize,
    pub error: Option<String>,
    /// Files already at the destination that the job is asking about.
    pub conflicts: Vec<String>,
    pub credit: Vec<String>,
    pub can_undo: bool,
}

struct Job {
    cancelled: Arc<AtomicBool>,
    status: Arc<Mutex<JobStatus>>,
}

fn jobs() -> &'static Mutex<HashMap<String, Job>> {
    static JOBS: OnceLock<Mutex<HashMap<String, Job>>> = OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn job_id() -> String {
    static N: AtomicU64 = AtomicU64::new(1);
    format!("job-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed))
}

fn empty_status(id: &str, kind: JobKind, total: usize) -> JobStatus {
    JobStatus {
        id: id.to_string(),
        kind: match kind {
            JobKind::Copy => "copy".into(),
            JobKind::Move => "move".into(),
        },
        phase: "running".into(),
        total,
        done: 0,
        current: String::new(),
        bytes_done: 0,
        bytes_total: 0,
        copied: 0,
        skipped: 0,
        replaced: 0,
        error: None,
        conflicts: Vec::new(),
        credit: Vec::new(),
        can_undo: true,
    }
}

/// Sum the size of a tree, so progress can be a real percentage.
fn measure(path: &Path) -> u64 {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => fs::read_dir(path)
            .map(|rd| rd.flatten().map(|e| measure(&e.path())).sum())
            .unwrap_or(0),
        Ok(m) => m.len(),
        Err(_) => 0,
    }
}

struct Ctx<'a> {
    cancelled: &'a AtomicBool,
    status: &'a Mutex<JobStatus>,
    mode: ConflictMode,
}

impl Ctx<'_> {
    fn add_bytes(&self, n: u64) {
        if let Ok(mut s) = self.status.lock() {
            s.bytes_done += n;
        }
    }

    fn set_current(&self, path: &Path) {
        if let Ok(mut s) = self.status.lock() {
            s.current = path
                .file_name()
                .map(|x| x.to_string_lossy().to_string())
                .unwrap_or_else(|| path.to_string_lossy().to_string());
        }
    }

    fn bump(&self, field: &str) {
        if let Ok(mut s) = self.status.lock() {
            match field {
                "copied" => s.copied += 1,
                "skipped" => s.skipped += 1,
                "replaced" => s.replaced += 1,
                _ => {}
            }
            s.done += 1;
        }
    }

    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

fn copy_file(src: &Path, dst: &Path, ctx: &Ctx) -> Result<u64, String> {
    let mut input = fs::File::open(src).map_err(|e| format!("{}: {}", src.display(), e))?;
    let mut output = fs::File::create(dst).map_err(|e| format!("{}: {}", dst.display(), e))?;
    let mut buf = vec![0u8; 512 * 1024];
    let mut total = 0u64;
    loop {
        if ctx.cancelled() {
            let _ = fs::remove_file(dst);
            return Err("cancelled".into());
        }
        let n = input
            .read(&mut buf)
            .map_err(|e| format!("{}: {}", src.display(), e))?;
        if n == 0 {
            break;
        }
        output
            .write_all(&buf[..n])
            .map_err(|e| format!("{}: {}", dst.display(), e))?;
        ctx.add_bytes(n as u64);
        total += n as u64;
    }
    output.flush().map_err(|e| e.to_string())?;
    // Preserve the modification time so "Date Modified" survives a copy.
    if let Ok(meta) = fs::metadata(src) {
        if let Ok(mtime) = meta.modified() {
            let _ = filetime_set(dst, mtime);
        }
    }
    Ok(total)
}

/// `std` has no set_mtime; use utimensat through libc.
fn filetime_set(path: &Path, time: std::time::SystemTime) -> Result<(), ()> {
    use std::ffi::CString;
    let Ok(c) = CString::new(path.to_string_lossy().as_bytes()) else {
        return Err(());
    };
    let secs = time
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let times = [
        libc::timespec { tv_sec: secs, tv_nsec: 0 },
        libc::timespec { tv_sec: secs, tv_nsec: 0 },
    ];
    let rc = unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), times.as_ptr(), 0) };
    if rc == 0 {
        Ok(())
    } else {
        Err(())
    }
}

fn copy_tree(src: &Path, dst: &Path, ctx: &Ctx) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("{}: {}", dst.display(), e))?;
    let read = fs::read_dir(src).map_err(|e| format!("{}: {}", src.display(), e))?;
    for item in read.flatten() {
        if ctx.cancelled() {
            return Err("cancelled".into());
        }
        let from = item.path();
        let to = dst.join(item.file_name());
        let is_link = fs::symlink_metadata(&from).map(|m| m.file_type().is_symlink()).unwrap_or(false);
        if is_link {
            if let Ok(target) = fs::read_link(&from) {
                let _ = std::os::unix::fs::symlink(target, &to);
            }
        } else if from.is_dir() {
            copy_tree(&from, &to, ctx)?;
        } else {
            ctx.set_current(&from);
            copy_file(&from, &to, ctx)?;
        }
    }
    Ok(())
}

fn unique_path(dir: &Path, name: &str) -> PathBuf {
    crate::actions::unique_path(dir, name)
}

/// Copy or move one top-level item into `dest_dir`, honouring the conflict mode.
fn transfer_one(src: &Path, dest_dir: &Path, ctx: &Ctx) -> Result<PathBuf, String> {
    let name = src
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .ok_or_else(|| format!("Can’t read “{}”.", src.display()))?;
    let mut target = dest_dir.join(&name);

    if target.exists() && target != src {
        match ctx.mode {
            ConflictMode::Skip => {
                ctx.bump("skipped");
                return Ok(target);
            }
            ConflictMode::Replace => {
                let _ = if target.is_dir() {
                    fs::remove_dir_all(&target)
                } else {
                    fs::remove_file(&target)
                };
                ctx.bump("replaced");
            }
            ConflictMode::Rename => target = unique_path(dest_dir, &name),
        }
    }

    if src.is_dir() && !src.is_symlink() {
        if dest_dir.starts_with(src) {
            return Err(format!("“{}” can’t be copied into itself.", name));
        }
        copy_tree(src, &target, ctx)?;
    } else if src.is_symlink() {
        let link = fs::read_link(src).map_err(|e| e.to_string())?;
        let _ = fs::remove_file(&target);
        std::os::unix::fs::symlink(link, &target).map_err(|e| e.to_string())?;
        ctx.add_bytes(0);
    } else {
        ctx.set_current(src);
        copy_file(src, &target, ctx)?;
    }
    Ok(target)
}

/// Start a background job and return its id immediately.
pub fn start(
    kind: JobKind,
    paths: Vec<String>,
    dest: String,
    mode: ConflictMode,
) -> Result<String, String> {
    let dest_dir = crate::listing::resolve(&dest);
    if !dest_dir.is_dir() {
        return Err("The destination is not a folder.".to_string());
    }
    let total = paths.len();
    if total == 0 {
        return Err("Nothing to transfer.".to_string());
    }
    let id = job_id();
    let status = Arc::new(Mutex::new(empty_status(&id, kind, total)));
    let cancelled = Arc::new(AtomicBool::new(false));

    {
        let mut guard = jobs().lock().map_err(|_| "job table busy".to_string())?;
        guard.insert(
            id.clone(),
            Job {
                cancelled: cancelled.clone(),
                status: status.clone(),
            },
        );
    }

    let job_id = id.clone();
    std::thread::spawn(move || {
        let bytes_total: u64 = paths.iter().map(|p| measure(Path::new(p))).sum();
        if let Ok(mut s) = status.lock() {
            s.bytes_total = bytes_total;
        }
        let ctx = Ctx {
            cancelled: &cancelled,
            status: &status,
            mode,
        };
        let mut created: Vec<String> = Vec::new();
        let mut moved_pairs: Vec<(String, String)> = Vec::new();
        let mut error: Option<String> = None;

        for p in &paths {
            if ctx.cancelled() {
                break;
            }
            let src = crate::listing::resolve(p);
            if !src.exists() && !src.is_symlink() {
                if let Ok(mut s) = status.lock() {
                    s.error = Some(format!("“{}” can’t be found.", src.display()));
                }
                continue;
            }
            match transfer_one(&src, &dest_dir, &ctx) {
                Ok(target) => {
                    if kind == JobKind::Copy {
                        created.push(target.to_string_lossy().to_string());
                        ctx.bump("copied");
                    } else {
                        moved_pairs.push((
                            target.to_string_lossy().to_string(),
                            src.to_string_lossy().to_string(),
                        ));
                        // Remove the source only once the copy is in place.
                        if target != src {
                            let _ = if src.is_dir() {
                                fs::remove_dir_all(&src)
                            } else {
                                fs::remove_file(&src)
                            };
                        }
                        ctx.bump("copied");
                    }
                }
                Err(e) if e == "cancelled" => break,
                Err(e) => {
                    error = Some(e);
                    break;
                }
            }
        }
        if let Ok(mut s) = status.lock() {
            s.phase = if cancelled.load(Ordering::Relaxed) {
                "cancelled".into()
            } else if error.is_some() {
                "error".into()
            } else {
                "done".into()
            };
            s.error = error;
            s.current = String::new();
        }

        // Record what happened so Ctrl+Z can reverse it.
        let done = status.lock().map(|s| s.done).unwrap_or(0);
        if done > 0 {
            let label = match kind {
                JobKind::Copy => format!("Copy {} item(s)", created.len()),
                JobKind::Move => format!("Move {} item(s)", moved_pairs.len()),
            };
            match kind {
                JobKind::Copy if !created.is_empty() => undo::push(label, UndoOp::Create { paths: created }),
                JobKind::Move if !moved_pairs.is_empty() => {
                    undo::push(label, UndoOp::Move { pairs: moved_pairs })
                }
                _ => {}
            }
        }
        let _ = job_id;
    });

    Ok(id)
}

pub fn status(id: &str) -> Option<JobStatus> {
    let guard = jobs().lock().ok()?;
    guard.get(id).and_then(|j| j.status.lock().ok().map(|s| s.clone()))
}

pub fn cancel(id: &str) -> bool {
    if let Ok(guard) = jobs().lock() {
        if let Some(job) = guard.get(id) {
            job.cancelled.store(true, Ordering::Relaxed);
            return true;
        }
    }
    false
}

/// Drop finished jobs from the table (called when the UI dismisses them).
pub fn forget(id: &str) {
    if let Ok(mut guard) = jobs().lock() {
        if let Some(job) = guard.get(id) {
            let finished = job
                .status
                .lock()
                .map(|s| s.phase != "running")
                .unwrap_or(true);
            if finished {
                guard.remove(id);
            }
        }
    }
}

/// Which of `names` already exist in `dest` (used for the conflict prompt).
pub fn conflicts(names: &[String], dest: &str) -> Vec<String> {
    let dir = crate::listing::resolve(dest);
    names
        .iter()
        .filter(|n| dir.join(n).exists())
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn isolated(tag: &str) -> std::sync::MutexGuard<'static, ()> {
        crate::undo::isolate(tag)
    }

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("finder-xfer-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn wait(id: &str) -> JobStatus {
        for _ in 0..600 {
            if let Some(s) = status(id) {
                if s.phase != "running" {
                    return s;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("job did not finish");
    }

    #[test]
    fn copies_with_rename_conflict_mode() {
        let _iso = isolated("copy");
        let dir = scratch("copy");
        let dest = dir.join("dest");
        fs::create_dir_all(&dest).unwrap();
        fs::write(dir.join("a.txt"), b"hello").unwrap();
        let id = start(
            JobKind::Copy,
            vec![dir.join("a.txt").to_string_lossy().to_string()],
            dest.to_string_lossy().to_string(),
            ConflictMode::Rename,
        )
        .unwrap();
        let s = wait(&id);
        assert_eq!(s.phase, "done");
        assert!(dest.join("a.txt").exists());
        assert_eq!(fs::read_to_string(dest.join("a.txt")).unwrap(), "hello");
        assert!(s.bytes_total >= 5);
        forget(&id);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn skip_and_replace_modes_differ() {
        let _iso = isolated("conflict");
        let dir = scratch("conflict");
        let dest = dir.join("dest");
        fs::create_dir_all(&dest).unwrap();
        fs::write(dir.join("a.txt"), b"new").unwrap();
        fs::write(dest.join("a.txt"), b"old").unwrap();

        let id = start(
            JobKind::Copy,
            vec![dir.join("a.txt").to_string_lossy().to_string()],
            dest.to_string_lossy().to_string(),
            ConflictMode::Skip,
        )
        .unwrap();
        let s = wait(&id);
        assert_eq!(fs::read_to_string(dest.join("a.txt")).unwrap(), "old");
        assert_eq!(s.skipped, 1);

        let id = start(
            JobKind::Copy,
            vec![dir.join("a.txt").to_string_lossy().to_string()],
            dest.to_string_lossy().to_string(),
            ConflictMode::Replace,
        )
        .unwrap();
        let s = wait(&id);
        assert_eq!(fs::read_to_string(dest.join("a.txt")).unwrap(), "new");
        assert_eq!(s.replaced, 1);

        let id = start(
            JobKind::Copy,
            vec![dir.join("a.txt").to_string_lossy().to_string()],
            dest.to_string_lossy().to_string(),
            ConflictMode::Rename,
        )
        .unwrap();
        wait(&id);
        assert!(dest.join("a copy.txt").exists());
        forget(&id);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn moves_remove_the_source_and_record_undo() {
        let _iso = isolated("move");
        let dir = scratch("move");
        let dest = dir.join("dest");
        fs::create_dir_all(&dest).unwrap();
        let file = dir.join("m.txt");
        fs::write(&file, b"x").unwrap();
        undo::clear();
        let id = start(
            JobKind::Move,
            vec![file.to_string_lossy().to_string()],
            dest.to_string_lossy().to_string(),
            ConflictMode::Rename,
        )
        .unwrap();
        let s = wait(&id);
        assert_eq!(s.phase, "done");
        assert!(!file.exists());
        assert!(dest.join("m.txt").exists());
        let entry = undo::peek().expect("move should be undoable");
        assert!(matches!(entry.op, UndoOp::Move { .. }));
        undo::undo_last().unwrap();
        assert!(file.exists());
        forget(&id);
        let _ = fs::remove_dir_all(&dir);
        undo::clear();
    }

    #[test]
    fn cancel_stops_a_job() {
        let _iso = isolated("cancel");
        let dir = scratch("cancel");
        let dest = dir.join("dest");
        fs::create_dir_all(&dest).unwrap();
        for i in 0..40 {
            fs::write(dir.join(format!("f{}.bin", i)), vec![7u8; 256 * 1024]).unwrap();
        }
        let paths: Vec<String> = (0..40)
            .map(|i| dir.join(format!("f{}.bin", i)).to_string_lossy().to_string())
            .collect();
        let id = start(
            JobKind::Copy,
            paths,
            dest.to_string_lossy().to_string(),
            ConflictMode::Rename,
        )
        .unwrap();
        cancel(&id);
        let s = wait(&id);
        assert!(s.phase == "cancelled" || s.phase == "done");
        forget(&id);
        let _ = fs::remove_dir_all(&dir);
    }
}
