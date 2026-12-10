//! Putting the selected paths on the *system* clipboard.
//!
//! The app keeps its own clipboard (localStorage) so a copy in one window can be
//! pasted in another, but something outside the app — a terminal, an editor,
//! another file manager — only sees the desktop clipboard. Nautilus publishes
//! the copied paths there, so ⌘C followed by a paste in a terminal gives you the
//! path; this does the same, using whichever clipboard tool this machine has.
//!
//! No new dependency: `wl-copy` (Wayland), `xclip` or `xsel` (X11) are all we
//! need, and a missing one simply falls through to the next.

use std::io::Write;
use std::process::{Command, Stdio};

/// The text a copy should leave on the clipboard: one absolute path per line.
///
/// Surrounding whitespace and a trailing slash are dropped (`/` itself is kept),
/// and blank entries are ignored, so a stray space never lands on the clipboard.
pub fn text_for(paths: &[String]) -> String {
    paths
        .iter()
        .filter_map(|p| {
            let t = p.trim();
            if t.is_empty() {
                return None;
            }
            Some(if t == "/" { t.to_string() } else { t.trim_end_matches('/').to_string() })
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn run_with_stdin(cmd: &str, args: &[&str], text: &str) -> bool {
    let Ok(mut child) = Command::new(cmd)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
    }
    matches!(child.wait(), Ok(status) if status.success())
}

/// Write `text` to the desktop clipboard. Fails when no clipboard tool exists.
pub fn set_text(text: &str) -> Result<(), String> {
    if text.is_empty() {
        return Err("There is nothing to copy.".to_string());
    }
    // Wayland first, then X11.
    let candidates: [(&str, &[&str]); 3] = [
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
    ];
    for (cmd, args) in candidates {
        if run_with_stdin(cmd, args, text) {
            return Ok(());
        }
    }
    Err("No clipboard tool (wl-copy, xclip or xsel) is installed.".to_string())
}

/// Copy these paths to the desktop clipboard, one per line.
pub fn copy_paths(paths: &[String]) -> Result<(), String> {
    set_text(&text_for(paths))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_one_path_per_line() {
        let paths = vec![
            "/home/me/notes.txt".to_string(),
            "/home/me/a folder/".to_string(),
        ];
        assert_eq!(text_for(&paths), "/home/me/notes.txt\n/home/me/a folder");
    }

    #[test]
    fn blank_entries_are_dropped_and_root_is_kept() {
        assert_eq!(text_for(&[]), "");
        assert_eq!(text_for(&[" ".to_string()]), "");
        assert_eq!(text_for(&["/".to_string()]), "/");
        assert_eq!(
            text_for(&["/home/me/x.txt".to_string(), "  ".to_string(), "/tmp/".to_string()]),
            "/home/me/x.txt\n/tmp"
        );
        assert!(set_text("").is_err(), "empty text is refused before spawning");
    }
}
