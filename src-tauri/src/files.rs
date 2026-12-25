//! Copies of attachments outside the mail store.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const COPY_PREFIX: &str = "opentelex-open-";
const KEEP_COPIES: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_NAME_BYTES: usize = 200;

/// Kinds that open in a viewer. Everything else asks first, so a type nobody
/// thought of is treated like a program rather than like a document.
const DOCUMENTS: &[&str] = &[
    "7z", "aac", "avi", "avif", "bmp", "csv", "doc", "docx", "eml", "epub", "flac", "gif", "gz",
    "heic", "heif", "ics", "jpeg", "jpg", "json", "key", "log", "m4a", "m4v", "md", "mkv", "mov",
    "mp3", "mp4", "numbers", "odp", "ods", "odt", "ogg", "opus", "pages", "pdf", "png", "ppt",
    "pptx", "rar", "rtf", "tar", "tif", "tiff", "tsv", "txt", "vcf", "wav", "webm", "webp", "xls",
    "xlsx", "zip",
];

pub fn opens_directly(name: &str) -> bool {
    extension(name).is_some_and(|ext| DOCUMENTS.contains(&ext.to_lowercase().as_str()))
}

fn extension(name: &str) -> Option<&str> {
    Path::new(name).extension()?.to_str()
}

/// The sender's file name without anything that could leave the folder, hide
/// the file or disguise its type.
pub fn safe_name(raw: &str) -> String {
    let last = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last
        .chars()
        .filter(|c| !c.is_control() && !is_invisible(*c))
        .map(|c| if ":*?\"<>|".contains(c) { '_' } else { c })
        .collect();
    let name = clean.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if name.is_empty() {
        return "attachment".into();
    }
    let name = shorten(name);
    let stem = name.split('.').next().unwrap_or_default().to_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|c: char| c.is_ascii_digit()));
    if device { format!("_{name}") } else { name }
}

/// Text from outside as it can be shown in a dialog: one line, nothing hidden.
pub fn plain_line(raw: &str) -> String {
    raw.chars()
        .filter(|c| !is_invisible(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Zero-width and text direction characters, as in "invoice\u{202e}fdp.exe".
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// Keeps the extension, which decides what opens the file.
fn shorten(name: &str) -> String {
    if name.len() <= MAX_NAME_BYTES {
        return name.into();
    }
    let suffix = extension(name)
        .filter(|ext| ext.len() <= 16)
        .map(|ext| format!(".{ext}"))
        .unwrap_or_default();
    let mut end = MAX_NAME_BYTES - suffix.len();
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{suffix}", &name[..end])
}

/// A copy under its real name in a new folder only this user can read, for a
/// viewer to open.
pub fn private_copy(source: &Path, name: &str) -> io::Result<PathBuf> {
    let path = copy_to_own_folder(source, name, &std::env::temp_dir(), COPY_PREFIX)?;
    // Without the mark macOS would run a program without its usual warning.
    if let Err(e) = mark_as_downloaded(&path) {
        let _ = fs::remove_file(&path);
        return Err(e);
    }
    Ok(path)
}

/// Copies into a new folder below `parent`, so equal names never meet.
pub fn copy_to_own_folder(
    source: &Path,
    name: &str,
    parent: &Path,
    prefix: &str,
) -> io::Result<PathBuf> {
    let mut folder = tempfile::Builder::new();
    folder.prefix(prefix);
    #[cfg(unix)]
    folder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    let folder = folder.tempdir_in(parent)?;
    let path = folder.path().join(name);
    copy_new(source, &path)?;
    let _ = folder.keep();
    Ok(path)
}

/// Writes to a path from the save dialog, which has already asked about
/// replacing an existing file.
pub fn save(source: &Path, target: &Path) -> io::Result<()> {
    io::copy(&mut File::open(source)?, &mut File::create(target)?)?;
    // Some network and USB drives cannot store the mark.
    if let Err(e) = mark_as_downloaded(target) {
        tracing::debug!("could not mark a saved attachment: {e}");
    }
    Ok(())
}

/// Copies into a folder under a name that is still free there.
pub fn save_unique(source: &Path, folder: &Path, name: &str) -> io::Result<PathBuf> {
    let suffix = extension(name).map(|ext| format!(".{ext}"));
    let suffix = suffix.unwrap_or_default();
    let stem = &name[..name.len() - suffix.len()];
    for n in 0..1000 {
        let path = folder.join(match n {
            0 => name.to_owned(),
            n => format!("{stem} ({n}){suffix}"),
        });
        match copy_new(source, &path) {
            Ok(()) => {
                if let Err(e) = mark_as_downloaded(&path) {
                    let _ = fs::remove_file(&path);
                    return Err(e);
                }
                return Ok(path);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

fn copy_new(source: &Path, target: &Path) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    io::copy(&mut File::open(source)?, &mut options.open(target)?)?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn mark_as_downloaded(path: &Path) -> io::Result<()> {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let mark = format!("0083;{now:08x};{};", crate::APP_NAME);
    xattr::set(path, "com.apple.quarantine", mark.as_bytes())
}

#[cfg(not(target_os = "macos"))]
fn mark_as_downloaded(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Deletes the opened copies of earlier days.
pub fn remove_old_copies() {
    let Ok(entries) = fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let ours = entry.file_name().to_string_lossy().starts_with(COPY_PREFIX);
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > KEEP_COPIES));
        if ours && old {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_escape_hide_or_disguise() {
        let cases = [
            ("report.pdf", "report.pdf"),
            ("../../etc/passwd", "passwd"),
            ("C:\\Windows\\evil.exe", "evil.exe"),
            (".hidden", "hidden"),
            ("evil.exe. ", "evil.exe"),
            ("invoice\u{202e}fdp.exe", "invoicefdp.exe"),
            ("a\0b\n.txt", "ab.txt"),
            ("con.txt", "_con.txt"),
            ("..", "attachment"),
            ("", "attachment"),
            ("Året \u{2013} plan.docx", "Året \u{2013} plan.docx"),
        ];
        for (raw, expected) in cases {
            assert_eq!(safe_name(raw), expected, "{raw:?}");
        }
        let long = safe_name(&format!("{}.pdf", "é".repeat(300)));
        assert!(long.len() <= MAX_NAME_BYTES && long.ends_with(".pdf"));
    }

    #[test]
    fn programs_scripts_and_unknown_kinds_ask_first() {
        for name in [
            "a.app",
            "a.command",
            "a.sh",
            "a.exe",
            "a.scpt",
            "a.jar",
            "a.html",
            "a.HTM",
            "a.svg",
            "a.dmg",
            "a.pkg",
            "a.webloc",
            "a.terminal",
            "a.js",
            "a.docm",
            "a.lnk",
            "a.pdf.exe",
            "noextension",
            "a.zzz",
        ] {
            assert!(!opens_directly(name), "{name}");
        }
        for name in ["a.pdf", "a.PNG", "a.docx", "a.ics", "a.zip"] {
            assert!(opens_directly(name), "{name}");
        }
    }

    #[test]
    fn a_private_copy_keeps_its_name_and_is_marked() {
        let mut source = tempfile::NamedTempFile::new().unwrap();
        io::Write::write_all(&mut source, b"hello").unwrap();
        let copy = private_copy(source.path(), "run me.command").unwrap();
        assert_eq!(copy.file_name().unwrap(), "run me.command");
        assert_eq!(fs::read(&copy).unwrap(), b"hello");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&copy), 0o600);
            assert_eq!(mode(copy.parent().unwrap()), 0o700);
        }
        #[cfg(target_os = "macos")]
        assert!(xattr::get(&copy, "com.apple.quarantine").unwrap().is_some());
        fs::remove_dir_all(copy.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_saved_copy_never_replaces_a_file() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("source");
        fs::write(&source, b"new").unwrap();
        fs::write(folder.path().join("a.tar.gz"), b"old").unwrap();
        let names: Vec<_> = (0..2)
            .map(|_| save_unique(&source, folder.path(), "a.tar.gz").unwrap())
            .map(|path| path.file_name().unwrap().to_owned())
            .collect();
        assert_eq!(names, ["a.tar (1).gz", "a.tar (2).gz"]);
        assert_eq!(fs::read(folder.path().join("a.tar.gz")).unwrap(), b"old");
        #[cfg(unix)]
        {
            // A dangling link counts as taken; it is not followed.
            std::os::unix::fs::symlink("/nowhere", folder.path().join("b")).unwrap();
            let saved = save_unique(&source, folder.path(), "b").unwrap();
            assert_eq!(saved, folder.path().join("b (1)"));
        }
    }
}
