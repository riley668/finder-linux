//! Batch rename with a live preview.

use crate::undo::{self, UndoOp};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct RenameRule {
    /// Substring mode: literal text to replace.
    pub find: String,
    pub replace: String,
    /// Pattern mode: "%n" original stem, "%e" extension, "%c" counter.
    pub pattern: String,
    pub counter_start: u32,
    pub counter_pad: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct RenamePreview {
    pub original: String,
    pub name: String,
    pub ok: bool,
    pub reason: Option<String>,
}

fn split_ext(name: &str) -> (String, String) {
    match name.rfind('.') {
        Some(i) if i > 0 && i < name.len() - 1 => (name[..i].to_string(), name[i + 1..].to_string()),
        _ => (name.to_string(), String::new()),
    }
}

fn new_stem(rule: &RenameRule, name: &str, counter: u32) -> String {
    let (stem, ext) = split_ext(name);
    if !rule.pattern.trim().is_empty() {
        let numbered = if rule.counter_pad > 0 {
            format!("{:0width$}", counter, width = rule.counter_pad)
        } else {
            counter.to_string()
        };
        return rule
            .pattern
            .replace("%n", &stem)
            .replace("%e", &ext)
            .replace("%c", &numbered);
    }
    if rule.find.is_empty() {
        return stem;
    }
    stem.replace(&rule.find, &rule.replace)
}

/// Compute what the rename would do, without touching the filesystem.
pub fn preview(paths: &[String], rule: &RenameRule) -> Vec<RenamePreview> {
    let mut out = Vec::with_capacity(paths.len());
    let mut seen: Vec<String> = Vec::new();
    for (i, p) in paths.iter().enumerate() {
        let path = PathBuf::from(p);
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_string()) else {
            continue;
        };
        let (_, ext) = split_ext(&name);
        let stem = new_stem(rule, &name, rule.counter_start + i as u32);
        let target = if stem.is_empty() {
            ext.clone()
        } else if ext.is_empty() || stem.ends_with(&format!(".{}", ext)) {
            stem.clone()
        } else {
            format!("{}.{}", stem, ext)
        };

        let sibling_exists = path
            .parent()
            .map(|parent| {
                let candidate = parent.join(&target);
                candidate.exists() && candidate != path
            })
            .unwrap_or(false);
        let duplicate_in_batch = seen.contains(&target);
        let invalid = target.trim().is_empty()
            || target.contains('/')
            || target == "."
            || target == "..";

        seen.push(target.clone());
        out.push(RenamePreview {
            original: name.clone(),
            name: target.clone(),
            ok: !invalid && !sibling_exists && !duplicate_in_batch && target != name,
            reason: if invalid {
                Some("Invalid name".to_string())
            } else if sibling_exists {
                Some("A file with this name exists".to_string())
            } else if duplicate_in_batch {
                Some("Two files would get the same name".to_string())
            } else if target == name {
                Some("Unchanged".to_string())
            } else {
                None
            },
        });
    }
    out
}

/// Apply the rename. Returns (old_path, new_path) pairs that succeeded.
pub fn apply(paths: &[String], rule: &RenameRule) -> Result<Vec<(String, String)>, String> {
    let plan = preview(paths, rule);
    let mut done: Vec<(String, String)> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    for (i, item) in plan.iter().enumerate() {
        if !item.ok {
            continue;
        }
        let Some(old_path) = paths.get(i) else { continue };
        let path = Path::new(old_path);
        let Some(parent) = path.parent() else { continue };
        let target = parent.join(&item.name);
        if target.exists() {
            errors.push(format!("“{}” already exists", item.name));
            continue;
        }
        match fs::rename(path, &target) {
            Ok(_) => done.push((
                target.to_string_lossy().to_string(),
                old_path.clone(),
            )),
            Err(e) => errors.push(format!("{}: {}", item.name, e)),
        }
    }

    if !done.is_empty() {
        undo::push(
            format!("Rename {} item(s)", done.len()),
            UndoOp::Rename { pairs: done.clone() },
        );
    }
    if done.is_empty() && !errors.is_empty() {
        return Err(errors.join("; "));
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn isolated(tag: &str) -> std::sync::MutexGuard<'static, ()> {
        crate::undo::isolate(tag)
    }

    fn rule_pattern(p: &str) -> RenameRule {
        RenameRule {
            pattern: p.to_string(),
            counter_start: 1,
            counter_pad: 2,
            ..Default::default()
        }
    }

    #[test]
    fn pattern_and_find_replace() {
        let paths = vec!["/tmp/Holiday one.jpg".to_string(), "/tmp/Holiday two.jpg".to_string()];
        let r = preview(&paths, &rule_pattern("%n-%c"));
        assert_eq!(r[0].name, "Holiday one-01.jpg");
        assert_eq!(r[1].name, "Holiday two-02.jpg");
        assert!(r[0].ok);

        let find = RenameRule {
            find: "Holiday".into(),
            replace: "Trip".into(),
            ..Default::default()
        };
        let r = preview(&paths, &find);
        assert_eq!(r[0].name, "Trip one.jpg");
    }

    #[test]
    fn detects_duplicates_and_invalid_names() {
        let paths = vec!["/tmp/a.txt".to_string(), "/tmp/b.txt".to_string()];
        let r = preview(&paths, &rule_pattern("same"));
        assert!(r[0].ok);
        assert!(!r[1].ok);
        assert_eq!(r[1].reason.as_deref(), Some("Two files would get the same name"));

        let bad = RenameRule { pattern: "with/slash".into(), ..Default::default() };
        assert!(!preview(&paths, &bad)[0].ok);
    }

    #[test]
    fn applies_renames_and_is_undoable() {
        let _iso = isolated("ren");
        let dir = std::env::temp_dir().join(format!("finder-rename-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let a = dir.join("one.txt");
        fs::write(&a, b"1").unwrap();
        undo::clear();
        let done = apply(&[a.to_string_lossy().to_string()], &rule_pattern("renamed-%c")).unwrap();
        assert_eq!(done.len(), 1);
        assert!(dir.join("renamed-01.txt").exists());
        undo::undo_last().unwrap();
        assert!(a.exists());
        let _ = fs::remove_dir_all(&dir);
        undo::clear();
    }
}
