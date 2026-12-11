//! Artwork for videos and Office documents.
//!
//! Images are previewed straight from the file; videos and documents are not,
//! so their artwork comes from two places:
//!
//! 1. The freedesktop.org thumbnail cache (`~/.cache/thumbnails/normal/…`),
//!    which GNOME fills using ffmpegthumbnailer, Evince and LibreOffice. Those
//!    are keyed by the MD5 of the file's `file://` URI, hence the small MD5
//!    below (the format is fixed, so a dependency is not worth it).
//! 2. On demand, `ensure` generates a video frame with ffmpegthumbnailer or
//!    ffmpeg, and renders the first page of an Office document with LibreOffice
//!    + pdftocairo. Results are cached by file mtime.
//!
//! Listings only ever *look up* the cache (cheap); generation happens when Quick
//! Look or the gallery asks about one specific file.

use crate::model;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn cache_home() -> PathBuf {
    std::env::var("XDG_CACHE_HOME")
        .ok()
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".cache")))
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

fn uri_for(path: &Path) -> String {
    crate::clipboard::uri_for(&path.to_string_lossy())
}

fn ext_of(path: &Path) -> String {
    path.extension()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

pub fn is_office_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "odp"
    )
}

/// Types whose artwork is a generated thumbnail rather than the file itself.
pub fn supports(ext: &str) -> bool {
    model::is_video_ext(ext) || is_office_ext(ext)
}

/// The freedesktop cache path for a file, if some thumbnailer already made one.
pub fn cached(path: &Path) -> Option<PathBuf> {
    let key = md5_hex(uri_for(path).as_bytes());
    for size in ["x-large", "large", "normal"] {
        let candidate = cache_home()
            .join("thumbnails")
            .join(size)
            .join(format!("{key}.png"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Cached thumbnail path for a listing row (computed only for supported types,
/// so ordinary files pay nothing).
pub fn thumb_for(path: &Path, ext: &str) -> Option<String> {
    if !supports(ext) {
        return None;
    }
    cached(path).map(|p| p.to_string_lossy().to_string())
}

fn generated_dir() -> PathBuf {
    cache_home().join("finder").join("thumbnails")
}

fn run(cmd: &str, args: &[&str]) -> bool {
    Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn ffmpeg_frame(input: &str, out: &str, seek: &str) -> bool {
    // `-update 1` is required: without it ffmpeg refuses to write one still image
    // to a plain .png name.
    run(
        "ffmpeg",
        &[
            "-y", "-loglevel", "error", "-ss", seek, "-i", input, "-frames:v", "1", "-update",
            "1", "-vf", "scale=512:-2", out,
        ],
    ) && Path::new(out).is_file()
}

fn video_thumb(input: &Path, out: &Path) -> bool {
    let input = input.to_string_lossy();
    let out = out.to_string_lossy();
    // ffmpegthumbnailer is purpose-built and fast; ffmpeg is the fallback.
    if run("ffmpegthumbnailer", &["-i", &input, "-o", &out, "-s", "512", "-q", "8"])
        && Path::new(&out.to_string()).is_file()
    {
        return true;
    }
    // One second in is usually more representative than frame zero; very short
    // clips have no frame there, so fall back to the first one.
    ffmpeg_frame(&input, &out, "1") || ffmpeg_frame(&input, &out, "0")
}

fn office_thumb(input: &Path, out: &Path) -> bool {
    let dir = generated_dir().join("office");
    if fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let pdf = dir.join(format!("{}.pdf", md5_hex(uri_for(input).as_bytes())));
    let input = input.to_string_lossy();
    let pdf_str = pdf.to_string_lossy();
    let out_str = out.to_string_lossy();
    let converted = run(
        "soffice",
        &["--headless", "--norestore", "--convert-to", "pdf", "--outdir", &dir.to_string_lossy(), &input],
    ) || run(
        "libreoffice",
        &["--headless", "--norestore", "--convert-to", "pdf", "--outdir", &dir.to_string_lossy(), &input],
    );
    converted && run("pdftocairo", &["-png", "-singlefile", "-scale-to", "512", &pdf_str, &out_str])
}

/// A thumbnail for one file, generating it when a tool is available. Returns
/// `None` when the type has no artwork or no thumbnailer is installed.
pub fn ensure(input: &str) -> Result<Option<String>, String> {
    let path = crate::listing::resolve(input);
    if let Some(hit) = cached(&path) {
        return Ok(Some(hit.to_string_lossy().to_string()));
    }
    let ext = ext_of(&path);
    if !supports(&ext) {
        return Ok(None);
    }
    let dir = generated_dir();
    fs::create_dir_all(&dir)
        .map_err(|e| format!("Could not create the thumbnail cache: {}", e))?;
    let out = dir.join(format!("{}.png", md5_hex(uri_for(&path).as_bytes())));

    // A thumbnail newer than its source is still valid.
    let fresh = fs::metadata(&out)
        .and_then(|m| m.modified())
        .ok()
        .zip(fs::metadata(&path).and_then(|m| m.modified()).ok())
        .map(|(thumb, source)| thumb >= source)
        .unwrap_or(false);
    if fresh {
        return Ok(Some(out.to_string_lossy().to_string()));
    }

    let made = if model::is_video_ext(&ext) {
        video_thumb(&path, &out)
    } else {
        office_thumb(&path, &out)
    };
    if made && out.is_file() {
        Ok(Some(out.to_string_lossy().to_string()))
    } else {
        Ok(None)
    }
}

/* ------------------------------------------------------------------- md5 */

/// MD5 (RFC 1321) of `data`, lowercase hex. Used only for the freedesktop
/// thumbnail cache key, which is fixed by the spec.
pub fn md5_hex(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    // K[i] = floor(|sin(i + 1)| * 2^32), the constants in RFC 1321.
    let mut k = [0u32; 64];
    for (i, slot) in k.iter_mut().enumerate() {
        *slot = (((i as f64) + 1.0).sin().abs() * 4_294_967_296.0) as u32;
    }

    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let (mut a0, mut b0, mut c0, mut d0) =
        (0x6745_2301u32, 0xefcd_ab89u32, 0x98ba_dcfeu32, 0x1032_5476u32);

    for chunk in msg.chunks(64) {
        let mut m = [0u32; 16];
        for (i, word) in m.iter_mut().enumerate() {
            let b = &chunk[i * 4..i * 4 + 4];
            *word = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let tmp = d;
            d = c;
            c = b;
            b = b.wrapping_add(
                a.wrapping_add(f)
                    .wrapping_add(k[i])
                    .wrapping_add(m[g])
                    .rotate_left(S[i]),
            );
            a = tmp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut out = String::with_capacity(32);
    for word in [a0, b0, c0, d0] {
        for byte in word.to_le_bytes() {
            out.push_str(&format!("{:02x}", byte));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_matches_the_rfc_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"The quick brown fox jumps over the lazy dog"),
            "9e107d9d372bb6826bd81d3542a419d6"
        );
    }

    #[test]
    fn office_and_video_are_thumbnailable() {
        assert!(supports("mp4"));
        assert!(supports("DOCX"));
        assert!(!supports("txt"));
        assert!(!supports("png"));
    }

    #[test]
    fn unknown_files_have_no_thumbnail() {
        assert!(ensure("/nonexistent/notes.txt").unwrap().is_none());
    }
}
