use crate::metadata::{write_xattr_string, write_xdg_tags};
use serde::{Deserialize, Serialize};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UndoRecord {
    /// File/dir was moved or renamed from `from` to `to`.
    Moved { from: PathBuf, to: PathBuf },
    /// A new file/dir was created (copy, archive, extracted dir); remove on undo.
    Created { path: PathBuf },
    /// File was moved to XDG Trash.
    Trashed {
        original: PathBuf,
        trash_file: PathBuf,
        trash_info: PathBuf,
    },
    /// Previous XDG tags before mutation.
    TagsChanged {
        path: PathBuf,
        previous_tags: Vec<String>,
    },
    /// Previous XDG comment before mutation.
    CommentChanged {
        path: PathBuf,
        previous_comment: String,
    },
    /// Previous Unix mode before lock/unlock.
    PermissionsChanged { path: PathBuf, previous_mode: u32 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UndoReport {
    pub reverted: Vec<String>,
    pub warnings: Vec<String>,
}

/// Apply undo records in reverse order to revert a processed file.
pub fn apply_undo(records: &[UndoRecord]) -> UndoReport {
    let mut reverted = Vec::new();
    let mut warnings = Vec::new();

    for rec in records.iter().rev() {
        match rec {
            UndoRecord::Moved { from, to } => {
                if !to.exists() {
                    warnings.push(format!(
                        "Cannot move back {}: no longer exists.",
                        to.display()
                    ));
                    continue;
                }
                if let Some(parent) = from.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                if let Err(e) = move_path_any_fs(to, from) {
                    warnings.push(format!(
                        "Failed to restore {} → {}: {e}",
                        to.display(),
                        from.display()
                    ));
                } else {
                    reverted.push(format!("Restored {}", from.display()));
                }
            }
            UndoRecord::Created { path } => {
                if !path.exists() {
                    continue;
                }
                let res = if path.is_dir() {
                    fs::remove_dir_all(path)
                } else {
                    fs::remove_file(path)
                };
                match res {
                    Ok(()) => reverted.push(format!("Removed created {}", path.display())),
                    Err(e) => warnings.push(format!("Failed to remove {}: {e}", path.display())),
                }
            }
            UndoRecord::Trashed {
                original,
                trash_file,
                trash_info,
            } => {
                if !trash_file.exists() {
                    warnings.push(format!(
                        "Trashed item {} is no longer in Trash.",
                        original.display()
                    ));
                    continue;
                }
                if let Some(parent) = original.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                if let Err(e) = move_path_any_fs(trash_file, original) {
                    warnings.push(format!(
                        "Failed to restore from Trash → {}: {e}",
                        original.display()
                    ));
                } else {
                    let _ = fs::remove_file(trash_info);
                    reverted.push(format!("Restored {} from Trash", original.display()));
                }
            }
            UndoRecord::TagsChanged {
                path,
                previous_tags,
            } => {
                if path.exists() {
                    match write_xdg_tags(path, previous_tags) {
                        Ok(()) => reverted.push(format!("Restored tags on {}", path.display())),
                        Err(e) => {
                            warnings.push(format!("Failed to restore tags on {}: {e}", path.display()))
                        }
                    }
                }
            }
            UndoRecord::CommentChanged {
                path,
                previous_comment,
            } => {
                if path.exists() {
                    match write_xattr_string(path, "user.xdg.comment", previous_comment) {
                        Ok(()) => reverted.push(format!("Restored comment on {}", path.display())),
                        Err(e) => warnings.push(format!(
                            "Failed to restore comment on {}: {e}",
                            path.display()
                        )),
                    }
                }
            }
            UndoRecord::PermissionsChanged {
                path,
                previous_mode,
            } => {
                if path.exists() {
                    let perms = fs::Permissions::from_mode(*previous_mode);
                    match fs::set_permissions(path, perms) {
                        Ok(()) => {
                            reverted.push(format!("Restored permissions on {}", path.display()))
                        }
                        Err(e) => warnings.push(format!(
                            "Failed to restore permissions on {}: {e}",
                            path.display()
                        )),
                    }
                }
            }
        }
    }

    UndoReport { reverted, warnings }
}

/// Move a file, symlink, or directory across filesystems safely (rename first, fallback copy+remove).
pub fn move_path_any_fs(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
            let ft = fs::symlink_metadata(from)?.file_type();
            if ft.is_symlink() {
                let target = fs::read_link(from)?;
                std::os::unix::fs::symlink(target, to)?;
                fs::remove_file(from)?;
            } else if ft.is_dir() {
                copy_dir_recursive(from, to)?;
                fs::remove_dir_all(from)?;
            } else {
                fs::copy(from, to)?;
                fs::remove_file(from)?;
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// Recursively copy a directory without following symlinks (recreating symlinks verbatim
/// and bounding recursion depth to prevent pathological nesting).
pub fn copy_dir_recursive(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    copy_dir_recursive_bounded(from, to, 0)
}

fn copy_dir_recursive_bounded(
    from: &std::path::Path,
    to: &std::path::Path,
    depth: u32,
) -> std::io::Result<()> {
    const MAX_COPY_DEPTH: u32 = 64;
    if depth > MAX_COPY_DEPTH {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Directory nesting exceeds 64-level safety limit",
        ));
    }
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        if ft.is_symlink() {
            let target = fs::read_link(&src)?;
            std::os::unix::fs::symlink(target, &dst)?;
        } else if ft.is_dir() {
            copy_dir_recursive_bounded(&src, &dst, depth + 1)?;
        } else if ft.is_file() {
            fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}
