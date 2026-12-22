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
        if self.is_dir {
            return None;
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
            return None;
        }

        // For PDFs, try external `pdftotext` when available (poppler-utils is preinstalled on Fedora).
        if self.kind == FileKind::Pdf {
            if let Some(txt) = extract_pdf_text(&self.path, max_bytes) {
                return Some(txt);
            }
            return None;
        }

        let file = fs::File::open(&self.path).ok()?;
        let mut buf = Vec::new();
        file.take(max_bytes as u64).read_to_end(&mut buf).ok()?;
        // Quick binary sniff: reject if NUL byte appears in first 1KB.
        let check_len = buf.len().min(1024);
        if buf[..check_len].contains(&0) {
            return None;
        }
        Some(String::from_utf8_lossy(&buf).to_string())
    }
}

fn extract_pdf_text(path: &Path, max_bytes: usize) -> Option<String> {
    let output = std::process::Command::new("pdftotext")
        .arg("-q")
        .arg("-l")
        .arg("5")
        .arg(path)
        .arg("-")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let slice = if output.stdout.len() > max_bytes {
        &output.stdout[..max_bytes]
    } else {
        &output.stdout
    };
    let s = String::from_utf8_lossy(slice).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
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
