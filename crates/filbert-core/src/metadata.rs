use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    Image,
    Video,
    Audio,
    Pdf,
    Document,
    Spreadsheet,
    Presentation,
    Archive,
    Code,
    Installer,
    DiskImage,
    Font,
    Text,
    AppImage,
    Folder,
    Other,
}

impl FileKind {
    pub const ALL: &'static [FileKind] = &[
        Self::Image,
        Self::Video,
        Self::Audio,
        Self::Pdf,
        Self::Document,
        Self::Spreadsheet,
        Self::Presentation,
        Self::Archive,
        Self::Code,
        Self::Installer,
        Self::DiskImage,
        Self::Font,
        Self::Text,
        Self::AppImage,
        Self::Folder,
        Self::Other,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Pdf => "pdf",
            Self::Document => "document",
            Self::Spreadsheet => "spreadsheet",
            Self::Presentation => "presentation",
            Self::Archive => "archive",
            Self::Code => "code",
            Self::Installer => "installer",
            Self::DiskImage => "disk_image",
            Self::Font => "font",
            Self::Text => "text",
            Self::AppImage => "app_image",
            Self::Folder => "folder",
            Self::Other => "other",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Image => "Image",
            Self::Video => "Video",
            Self::Audio => "Audio",
            Self::Pdf => "PDF",
            Self::Document => "Document",
            Self::Spreadsheet => "Spreadsheet",
            Self::Presentation => "Presentation",
            Self::Archive => "Archive",
            Self::Code => "Code",
            Self::Installer => "Installer",
            Self::DiskImage => "Disk Image",
            Self::Font => "Font",
            Self::Text => "Plain Text",
            Self::AppImage => "AppImage",
            Self::Folder => "Folder",
            Self::Other => "Other",
        }
    }

    pub fn classify(ext_lower: &str, is_dir: bool) -> Self {
        if is_dir {
            return Self::Folder;
        }
        match ext_lower {
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "heif" | "avif" | "bmp"
            | "tiff" | "tif" | "svg" | "ico" | "raw" | "cr2" | "nef" | "arw" | "dng" | "jxl" => {
                Self::Image
            }
            "mp4" | "mkv" | "mov" | "avi" | "webm" | "flv" | "wmv" | "m4v" | "mpg" | "mpeg"
            | "ogv" | "3gp" => Self::Video,
            "mp3" | "flac" | "wav" | "ogg" | "opus" | "m4a" | "aac" | "wma" | "aiff" | "alac" => {
                Self::Audio
            }
            "pdf" => Self::Pdf,
            "doc" | "docx" | "odt" | "rtf" | "pages" | "epub" => Self::Document,
            "xls" | "xlsx" | "ods" | "csv" | "tsv" | "numbers" => Self::Spreadsheet,
            "ppt" | "pptx" | "odp" | "key" => Self::Presentation,
            "zip" | "tar" | "gz" | "tgz" | "bz2" | "tbz2" | "xz" | "txz" | "zst" | "7z"
            | "rar" => Self::Archive,
            "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "go" | "c" | "h" | "cpp" | "hpp"
            | "java" | "kt" | "swift" | "sh" | "bash" | "zsh" | "fish" | "json" | "toml"
            | "yaml" | "yml" | "xml" | "html" | "css" | "scss" | "sql" | "lua" | "rb" | "php"
            | "zig" | "nix" => Self::Code,
            "appimage" => Self::AppImage,
            "rpm" | "deb" | "flatpak" | "flatpakref" | "snap" | "pkg" | "msi" | "exe" | "dmg" => {
                Self::Installer
            }
            "iso" | "img" | "qcow2" | "vdi" | "vmdk" => Self::DiskImage,
            "ttf" | "otf" | "woff" | "woff2" => Self::Font,
            "txt" | "md" | "markdown" | "log" | "rst" | "org" | "ini" | "cfg" | "conf" => {
                Self::Text
            }
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone)]
pub struct FileMetadata {
    pub path: PathBuf,
    pub full_name: String,
    pub stem: String,
    pub extension: String,
    pub parent_name: String,
    pub kind: FileKind,
    pub size: u64,
    pub modified: Timestamp,
    pub accessed: Timestamp,
    pub added: Timestamp,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub is_hidden: bool,
    pub is_locked: bool,
    pub tags: Vec<String>,
    pub comment: String,
    pub source_url: String,
    pub subfile_count: Option<u64>,
}

impl FileMetadata {
    pub fn from_path(path: &Path) -> std::io::Result<Self> {
        let meta = fs::symlink_metadata(path)?;
        let is_symlink = meta.file_type().is_symlink();
        let effective_meta = if is_symlink {
            fs::metadata(path).unwrap_or_else(|_| meta.clone())
        } else {
            meta.clone()
        };
        let is_dir = effective_meta.is_dir();

        let full_name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let is_hidden = full_name.starts_with('.');

        let (stem, extension) = split_compound_name(&full_name, is_dir);
        let ext_lower = extension.to_lowercase();
        let kind = FileKind::classify(&ext_lower, is_dir);

        let parent_name = path
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();

        let modified = effective_meta
            .modified()
            .ok()
            .and_then(|st| Timestamp::try_from(st).ok())
            .unwrap_or_else(Timestamp::now);
        let accessed = effective_meta
            .accessed()
            .ok()
            .and_then(|st| Timestamp::try_from(st).ok())
            .unwrap_or(modified);
        // Linux ext4/btrfs exposes btime via created(); fall back to modified if unsupported.
        let added = effective_meta
            .created()
            .ok()
            .and_then(|st| Timestamp::try_from(st).ok())
            .unwrap_or(modified);

        let mode = effective_meta.permissions().mode();
        // Locked means owner has no write bit (read-only).
        let is_locked = (mode & 0o200) == 0;

        let size = effective_meta.len();
        let tags = read_xdg_tags(path);
        let comment = read_xattr_string(path, "user.xdg.comment").unwrap_or_default();
        let source_url = read_xattr_string(path, "user.xdg.origin.url")
            .or_else(|| read_xattr_string(path, "xdg.origin.url"))
            .unwrap_or_default();

        let subfile_count = if is_dir {
            fs::read_dir(path)
                .ok()
                .map(|it| it.filter_map(|e| e.ok()).count() as u64)
        } else {
            None
        };

        Ok(Self {
            path: path.to_path_buf(),
            full_name,
            stem,
            extension,
            parent_name,
            kind,
            size,
            modified,
            accessed,
            added,
            is_dir,
            is_symlink,
            is_hidden,
            is_locked,
            tags,
            comment,
            source_url,
            subfile_count,
        })
    }

    /// Reads up to 256 KB of plain text from supported files for content matching.
    /// Avoids slurping large binaries or blocking on huge media files.
    pub fn read_text_preview(&self) -> Option<String> {
        self.read_text_preview_detailed().ok()
    }

    /// Reads up to 256 KB of searchable text from supported files, returning a
    /// human-readable diagnostic reason when no text could be extracted.
    pub fn read_text_preview_detailed(&self) -> Result<String, &'static str> {
        if self.is_dir {
            return Err("(folder)");
        }
        let max_bytes = 256 * 1024;
        // Skip obvious binary media/archive formats unless we can inspect text.
        if matches!(
            self.kind,
            FileKind::Image
                | FileKind::Video
                | FileKind::Audio
                | FileKind::Archive
                | FileKind::DiskImage
                | FileKind::Installer
                | FileKind::AppImage
                | FileKind::Font
        ) {
            return Err("(binary media/archive file)");
        }

        // For PDFs, extract selectable text (`pdftotext`), PDF metadata (`pdfinfo`),
        // and fall back to optional OCR (`pdftoppm` + `tesseract`) for image-only PDFs
        // such as rasterized shipping labels.
        if self.kind == FileKind::Pdf {
            return extract_pdf_text_detailed(&self.path, max_bytes);
        }

        let file = fs::File::open(&self.path).map_err(|_| "(unreadable file)")?;
        let mut buf = Vec::new();
        file.take(max_bytes as u64)
            .read_to_end(&mut buf)
            .map_err(|_| "(unreadable file)")?;
        // Quick binary sniff: reject if NUL byte appears in first 1KB.
        let check_len = buf.len().min(1024);
        if buf[..check_len].contains(&0) {
            return Err("(binary file)");
        }
        Ok(String::from_utf8_lossy(&buf).to_string())
    }
}

/// Output of a subprocess executed under a strict wall-clock timeout and byte cap.
pub struct TimedCommandOutput {
    pub status: std::process::ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Spawn a fire-and-forget child process (`notify-send`, `xdg-open`, `filbert-daemon`)
/// with stdio detached and reap its exit status on a lightweight background waiter thread
/// so long-running processes never accumulate `<defunct>` zombies.
pub fn spawn_and_reap(mut cmd: std::process::Command) -> std::io::Result<()> {
    use std::process::Stdio;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = cmd.spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Run `cmd` in its own Unix process group with bounded `stdout`/`stderr` pipes and
/// a wall-clock `timeout`. On timeout, kills the entire process group (`SIGKILL`) and
/// reaps the child before returning `ErrorKind::TimedOut`.
pub fn run_command_with_timeout(
    mut cmd: std::process::Command,
    timeout: std::time::Duration,
    max_stdout_bytes: usize,
) -> std::io::Result<TimedCommandOutput> {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    let mut child = cmd.spawn()?;
    let pgid = child.id() as libc::pid_t;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = stdout_pipe {
            let _ = p.take(max_stdout_bytes as u64).read_to_end(&mut buf);
        }
        buf
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = stderr_pipe {
            let _ = p.take(64 * 1024).read_to_end(&mut buf);
        }
        buf
    });

    let start = Instant::now();
    let deadline = start + timeout;
    loop {
        match child.try_wait()? {
            Some(status) => {
                let stdout = out_handle.join().unwrap_or_default();
                let stderr = err_handle.join().unwrap_or_default();
                return Ok(TimedCommandOutput {
                    status,
                    stdout,
                    stderr,
                });
            }
            None if Instant::now() >= deadline => {
                if pgid > 0 {
                    unsafe {
                        let _ = libc::kill(-pgid, libc::SIGKILL);
                    }
                }
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_handle.join();
                let _ = err_handle.join();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("Command timed out after {}s", timeout.as_secs().max(1)),
                ));
            }
            None => {
                let step = if start.elapsed() < Duration::from_millis(50) {
                    Duration::from_millis(5)
                } else {
                    Duration::from_millis(25)
                };
                std::thread::sleep(step);
            }
        }
    }
}

fn extract_pdf_metadata(path: &Path) -> Option<String> {
    let mut cmd = std::process::Command::new("pdfinfo");
    cmd.arg(path);
    let output = run_command_with_timeout(cmd, std::time::Duration::from_secs(5), 32 * 1024).ok()?;
    if !output.status.success() {
        return None;
    }
    let mut kept = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        for key in ["Title:", "Subject:", "Keywords:", "Author:", "Creator:", "Producer:"] {
            if let Some(rest) = line.strip_prefix(key) {
                let val = rest.trim();
                if !val.is_empty() {
                    kept.push(val.to_string());
                }
            }
        }
    }
    if kept.is_empty() {
        None
    } else {
        Some(kept.join(" "))
    }
}

/// Optional OCR fallback for scanned / image-only PDFs (e.g. rasterized shipping labels).
/// Uses `pdftoppm` (poppler-utils) + `tesseract` when both are installed, rendering page 1
/// into a temporary PNG that is immediately deleted.
fn extract_pdf_ocr_page1(path: &Path, max_bytes: usize) -> Result<String, std::io::ErrorKind> {
    let tmp_dir = std::env::temp_dir();
    let stem = format!("filbert-ocr-{}", uuid::Uuid::new_v4());
    let prefix = tmp_dir.join(&stem);
    let png_path = tmp_dir.join(format!("{stem}.png"));

    let mut ppm = std::process::Command::new("pdftoppm");
    ppm.args(["-png", "-r", "150", "-f", "1", "-l", "1", "-singlefile"])
        .arg(path)
        .arg(&prefix);
    match run_command_with_timeout(ppm, std::time::Duration::from_secs(12), 4096) {
        Ok(out) if out.status.success() && png_path.exists() => {}
        Ok(_) => {
            let _ = fs::remove_file(&png_path);
            return Err(std::io::ErrorKind::Other);
        }
        Err(e) => {
            let _ = fs::remove_file(&png_path);
            return Err(e.kind());
        }
    }

    let mut tess = std::process::Command::new("tesseract");
    tess.arg(&png_path).arg("stdout").args(["--psm", "6"]);
    let res = run_command_with_timeout(tess, std::time::Duration::from_secs(15), max_bytes);
    let _ = fs::remove_file(&png_path);

    match res {
        Ok(out) if out.status.success() => {
            let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
            Ok(txt)
        }
        Ok(_) => Err(std::io::ErrorKind::Other),
        Err(e) => Err(e.kind()),
    }
}

fn extract_pdf_text_detailed(path: &Path, max_bytes: usize) -> Result<String, &'static str> {
    let mut cmd = std::process::Command::new("pdftotext");
    cmd.arg("-q").arg("-l").arg("5").arg(path).arg("-");

    let mut parts: Vec<String> = Vec::new();
    let mut pdftotext_missing = false;
    let mut had_selectable_text = false;

    match run_command_with_timeout(cmd, std::time::Duration::from_secs(10), max_bytes) {
        Ok(output) if output.status.success() => {
            let s = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !s.is_empty() {
                had_selectable_text = true;
                parts.push(s);
            }
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            pdftotext_missing = true;
        }
        Err(_) => {}
    }

    // If no selectable text layer was found (common on rasterized shipping labels / scans),
    // try optional page-1 OCR via pdftoppm + tesseract when installed.
    let mut ocr_missing = false;
    if !had_selectable_text && !pdftotext_missing {
        match extract_pdf_ocr_page1(path, max_bytes) {
            Ok(ocr_txt) if !ocr_txt.is_empty() => parts.push(ocr_txt),
            Err(std::io::ErrorKind::NotFound) => ocr_missing = true,
            _ => {}
        }
    }

    // Also include PDF document metadata (/Title, /Creator, /Producer, etc.) so
    // creator/title labels remain searchable even on minimal/image PDFs.
    if let Some(meta_txt) = extract_pdf_metadata(path) {
        parts.push(meta_txt);
    }

    if !parts.is_empty() {
        let mut combined = parts.join("\n");
        if combined.len() > max_bytes {
            let mut end = max_bytes;
            while end > 0 && !combined.is_char_boundary(end) {
                end -= 1;
            }
            combined.truncate(end);
        }
        return Ok(combined);
    }

    if pdftotext_missing {
        Err("(install poppler-utils for PDF text)")
    } else if ocr_missing {
        Err("(image-only PDF — no text layer; install tesseract for OCR)")
    } else {
        Err("(PDF has no readable text)")
    }
}

/// Handles compound extensions like `.tar.gz`, `.tar.xz`, `.tar.bz2`, `.tar.zst`.
pub fn split_compound_name(full_name: &str, is_dir: bool) -> (String, String) {
    if is_dir {
        return (full_name.to_string(), String::new());
    }
    let lower = full_name.to_lowercase();
    for compound in [".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst"] {
        if lower.ends_with(compound) && full_name.len() > compound.len() {
            let cut = full_name.len() - compound.len();
            return (
                full_name[..cut].to_string(),
                full_name[cut + 1..].to_string(),
            );
        }
    }
    // Leading dotfile without extension (e.g. `.bashrc`)
    if full_name.starts_with('.') && full_name[1..].find('.').is_none() {
        return (full_name.to_string(), String::new());
    }
    match full_name.rfind('.') {
        Some(idx) if idx > 0 => (
            full_name[..idx].to_string(),
            full_name[idx + 1..].to_string(),
        ),
        _ => (full_name.to_string(), String::new()),
    }
}

pub fn read_xattr_string(path: &Path, key: &str) -> Option<String> {
    xattr::get(path, key)
        .ok()
        .flatten()
        .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_string())
}

pub fn write_xattr_string(path: &Path, key: &str, value: &str) -> std::io::Result<()> {
    if value.is_empty() {
        match xattr::remove(path, key) {
            Ok(()) => Ok(()),
            Err(e) if e.raw_os_error() == Some(libc::ENODATA) => Ok(()),
            Err(e) => Err(e),
        }
    } else {
        xattr::set(path, key, value.as_bytes())
    }
}

pub fn read_xdg_tags(path: &Path) -> Vec<String> {
    read_xattr_string(path, "user.xdg.tags")
        .map(|raw| {
            raw.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

pub fn write_xdg_tags(path: &Path, tags: &[String]) -> std::io::Result<()> {
    let mut dedup: Vec<String> = Vec::new();
    for t in tags {
        let trimmed = t.trim();
        if !trimmed.is_empty()
            && !dedup
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(trimmed))
        {
            dedup.push(trimmed.to_string());
        }
    }
    write_xattr_string(path, "user.xdg.tags", &dedup.join(","))
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}
