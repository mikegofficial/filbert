use crate::config::{Action, ArchiveFormat, CollisionPolicy};
use crate::metadata::{
    read_xattr_string, read_xdg_tags, write_xattr_string, write_xdg_tags, FileMetadata,
};
use crate::pattern::{
    expand_template, expand_template_safe_path, sanitize_filename, sanitize_relative_subpath,
    TemplateContext,
};
use crate::trash::{move_to_trash, TrashPaths};
use crate::undo::{copy_dir_recursive, move_path_any_fs, UndoRecord};
use jiff::Timestamp;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;
use walkdir::WalkDir;

pub struct ActionExecContext<'a> {
    pub rule_name: &'a str,
    pub folder_name: &'a str,
    pub captures: &'a HashMap<String, String>,
    pub counter: u64,
    pub trash: &'a TrashPaths,
    pub notifications_enabled: bool,
}

#[derive(Debug, Clone)]
pub struct ActionExecOutcome {
    pub final_path: PathBuf,
    pub summaries: Vec<String>,
    pub undo_records: Vec<UndoRecord>,
    pub continue_matching: bool,
    pub ignored: bool,
    pub descend_subfolders: bool,
    pub skipped: bool,
    pub error: Option<String>,
}

/// Execute an ordered list of actions on `initial_path`, tracking every reversible mutation.
pub fn execute_actions(
    actions: &[Action],
    initial_path: &Path,
    ctx: &ActionExecContext<'_>,
) -> ActionExecOutcome {
    let mut current_path = initial_path.to_path_buf();
    let mut summaries = Vec::new();
    let mut undo_records = Vec::new();
    let mut continue_matching = false;
    let mut ignored = false;
    let mut descend_subfolders = false;
    let mut skipped = false;
    let mut error = None;

    for action in actions {
        let meta = match FileMetadata::from_path(&current_path) {
            Ok(m) => m,
            Err(e) => {
                // Allow Notify / Pause / ContinueMatching even if file was already trashed by an earlier action.
                match action {
                    Action::Notify { title, body } => {
                        if ctx.notifications_enabled {
                            send_notification(title, body);
                        }
                        summaries.push(format!("Notified: {title}"));
                        continue;
                    }
                    Action::ContinueMatching => {
                        continue_matching = true;
                        continue;
                    }
                    Action::Pause { millis } => {
                        thread::sleep(Duration::from_millis((*millis).min(30_000)));
                        continue;
                    }
                    _ => {
                        error = Some(format!(
                            "Cannot inspect {}: {e}",
                            current_path.display()
                        ));
                        break;
                    }
                }
            }
        };

        let tpl_ctx = TemplateContext {
            meta: &meta,
            rule_name: ctx.rule_name,
            folder_name: ctx.folder_name,
            captures: ctx.captures,
            counter: ctx.counter,
            now: Timestamp::now(),
        };

        match action {
            Action::Ignore => {
                ignored = true;
                summaries.push("Ignored file".into());
                break;
            }
            Action::ContinueMatching => {
                continue_matching = true;
            }
            Action::DescendSubfolders => {
                if meta.is_dir {
                    descend_subfolders = true;
                    summaries.push("Descended into subfolder".into());
                }
            }
            Action::Pause { millis } => {
                thread::sleep(Duration::from_millis((*millis).min(30_000)));
                summaries.push(format!("Paused {millis} ms"));
            }
            Action::Move {
                destination,
                collision,
            } => {
                let dest_dir = expand_path_template(destination, &tpl_ctx);
                if let Err(e) = verify_dest_within_static_base(destination, &dest_dir) {
                    error = Some(format!("Move blocked: {e}"));
                    break;
                }
                match move_or_copy_to_dir(&current_path, &dest_dir, *collision, false, ctx.trash) {
                    Ok(MoveResult::Moved(target)) => {
                        undo_records.push(UndoRecord::Moved {
                            from: current_path.clone(),
                            to: target.clone(),
                        });
                        summaries.push(format!("Moved → {}", target.display()));
                        current_path = target;
                    }
                    Ok(MoveResult::TrashedDuplicate { tf, ti }) => {
                        undo_records.push(UndoRecord::Trashed {
                            original: current_path.clone(),
                            trash_file: tf,
                            trash_info: ti,
                        });
                        summaries.push("Moved duplicate to Trash".into());
                    }
                    Ok(MoveResult::Skipped) => {
                        skipped = true;
                        summaries.push("Skipped (already exists)".into());
                    }
                    Ok(MoveResult::Copied(_)) => unreachable!(),
                    Err(e) => {
                        error = Some(format!("Move failed: {e}"));
                        break;
                    }
                }
            }
            Action::Copy {
                destination,
                collision,
            } => {
                let dest_dir = expand_path_template(destination, &tpl_ctx);
                if let Err(e) = verify_dest_within_static_base(destination, &dest_dir) {
                    error = Some(format!("Copy blocked: {e}"));
                    break;
                }
                match move_or_copy_to_dir(&current_path, &dest_dir, *collision, true, ctx.trash) {
                    Ok(MoveResult::Copied(target)) => {
                        undo_records.push(UndoRecord::Created {
                            path: target.clone(),
                        });
                        summaries.push(format!("Copied → {}", target.display()));
                    }
                    Ok(MoveResult::Skipped) => {
                        skipped = true;
                        summaries.push("Skipped copy (already exists)".into());
                    }
                    Ok(MoveResult::TrashedDuplicate { .. }) => {
                        summaries.push("Skipped identical duplicate copy".into());
                    }
                    Ok(MoveResult::Moved(_)) => unreachable!(),
                    Err(e) => {
                        error = Some(format!("Copy failed: {e}"));
                        break;
                    }
                }
            }
            Action::Rename { pattern, collision } => {
                let expanded_raw = expand_template(pattern, &tpl_ctx);
                if expanded_raw.contains('/')
                    || expanded_raw.contains('\\')
                    || expanded_raw.contains('\0')
                    || expanded_raw.trim() == "."
                    || expanded_raw.trim() == ".."
                    || expanded_raw.trim().starts_with('.')
                {
                    error = Some(
                        "Rename blocked: rendered filename cannot contain path separators or start with '.'."
                            .into(),
                    );
                    break;
                }
                let rendered = sanitize_filename(&expanded_raw);
                let Some(parent) = current_path.parent() else {
                    error = Some("Cannot rename root path.".into());
                    break;
                };
                let target_candidate = parent.join(&rendered);
                if target_candidate == current_path {
                    summaries.push("Rename (unchanged)".into());
                    continue;
                }
                match resolve_collision(&current_path, &target_candidate, *collision, ctx.trash) {
                    Ok(CollisionOutcome::Proceed(final_target)) => {
                        if let Err(e) = fs::rename(&current_path, &final_target) {
                            error = Some(format!("Rename failed: {e}"));
                            break;
                        }
                        undo_records.push(UndoRecord::Moved {
                            from: current_path.clone(),
                            to: final_target.clone(),
                        });
                        summaries.push(format!("Renamed → {}", final_target.file_name().unwrap_or_default().to_string_lossy()));
                        current_path = final_target;
                    }
                    Ok(CollisionOutcome::TrashedDuplicate { tf, ti }) => {
                        undo_records.push(UndoRecord::Trashed {
                            original: current_path.clone(),
                            trash_file: tf,
                            trash_info: ti,
                        });
                        summaries.push("Moved duplicate to Trash".into());
                    }
                    Ok(CollisionOutcome::Skip) => {
                        skipped = true;
                        summaries.push("Skipped rename (target exists)".into());
                    }
                    Err(e) => {
                        error = Some(format!("Rename failed: {e}"));
                        break;
                    }
                }
            }
            Action::SortIntoSubfolder { pattern, collision } => {
                let Some(parent) = current_path.parent() else {
                    error = Some("Cannot sort root path.".into());
                    break;
                };
                let rel = sanitize_relative_subpath(&expand_template(pattern, &tpl_ctx));
                if rel.as_os_str().is_empty() {
                    summaries.push("Sort into subfolder (empty pattern)".into());
                    continue;
                }
                let dest_dir = parent.join(&rel);
                if let Err(e) = verify_canonical_within(&dest_dir, parent) {
                    error = Some(format!("Sort into subfolder blocked: {e}"));
                    break;
                }
                match move_or_copy_to_dir(&current_path, &dest_dir, *collision, false, ctx.trash) {
                    Ok(MoveResult::Moved(target)) => {
                        undo_records.push(UndoRecord::Moved {
                            from: current_path.clone(),
                            to: target.clone(),
                        });
                        summaries.push(format!("Sorted → {}/", rel.display()));
                        current_path = target;
                    }
                    Ok(MoveResult::TrashedDuplicate { tf, ti }) => {
                        undo_records.push(UndoRecord::Trashed {
                            original: current_path.clone(),
                            trash_file: tf,
                            trash_info: ti,
                        });
                        summaries.push("Moved duplicate to Trash".into());
                    }
                    Ok(MoveResult::Skipped) => {
                        skipped = true;
                        summaries.push("Skipped sort (already exists)".into());
                    }
                    Ok(MoveResult::Copied(_)) => unreachable!(),
                    Err(e) => {
                        error = Some(format!("Sort into subfolder failed: {e}"));
                        break;
                    }
                }
            }
            Action::MoveToTrash => match move_to_trash(&current_path, ctx.trash) {
                Ok((tf, ti)) => {
                    undo_records.push(UndoRecord::Trashed {
                        original: current_path.clone(),
                        trash_file: tf,
                        trash_info: ti,
                    });
                    summaries.push("Moved to Trash".into());
                }
                Err(e) => {
                    error = Some(format!("Move to Trash failed: {e}"));
                    break;
                }
            },
            Action::AddTags { tags } => {
                let prev = read_xdg_tags(&current_path);
                let mut next = prev.clone();
                for t in tags {
                    let expanded = expand_template(t, &tpl_ctx).trim().to_string();
                    if !expanded.is_empty()
                        && !next.iter().any(|x| x.eq_ignore_ascii_case(&expanded))
                    {
                        next.push(expanded);
                    }
                }
                if let Err(e) = write_xdg_tags(&current_path, &next) {
                    error = Some(format!("Add tags failed: {e}"));
                    break;
                }
                undo_records.push(UndoRecord::TagsChanged {
                    path: current_path.clone(),
                    previous_tags: prev,
                });
                summaries.push(format!("Tagged: {}", tags.join(", ")));
            }
            Action::RemoveTags { tags } => {
                let prev = read_xdg_tags(&current_path);
                let next: Vec<String> = prev
                    .iter()
                    .filter(|existing| !tags.iter().any(|t| t.eq_ignore_ascii_case(existing)))
                    .cloned()
                    .collect();
                if let Err(e) = write_xdg_tags(&current_path, &next) {
                    error = Some(format!("Remove tags failed: {e}"));
                    break;
                }
                undo_records.push(UndoRecord::TagsChanged {
                    path: current_path.clone(),
                    previous_tags: prev,
                });
                summaries.push(format!("Removed tags: {}", tags.join(", ")));
            }
            Action::SetComment { comment } => {
                let prev = read_xattr_string(&current_path, "user.xdg.comment").unwrap_or_default();
                let rendered = expand_template(comment, &tpl_ctx);
                if let Err(e) = write_xattr_string(&current_path, "user.xdg.comment", &rendered) {
                    error = Some(format!("Set comment failed: {e}"));
                    break;
                }
                undo_records.push(UndoRecord::CommentChanged {
                    path: current_path.clone(),
                    previous_comment: prev,
                });
                summaries.push("Updated comment".into());
            }
            Action::SetLocked { locked } => {
                let prev_mode = match fs::metadata(&current_path) {
                    Ok(m) => m.permissions().mode(),
                    Err(e) => {
                        error = Some(format!("Cannot read permissions: {e}"));
                        break;
                    }
                };
                let new_mode = if *locked {
                    prev_mode & !0o222
                } else {
                    prev_mode | 0o200
                };
                if let Err(e) = fs::set_permissions(&current_path, fs::Permissions::from_mode(new_mode))
                {
                    error = Some(format!("Change lock state failed: {e}"));
                    break;
                }
                undo_records.push(UndoRecord::PermissionsChanged {
                    path: current_path.clone(),
                    previous_mode: prev_mode,
                });
                summaries.push(if *locked {
                    "Locked file".into()
                } else {
                    "Unlocked file".into()
                });
            }
            Action::Archive {
                format,
                remove_original,
            } => match create_archive(&current_path, *format) {
                Ok(archive_path) => {
                    undo_records.push(UndoRecord::Created {
                        path: archive_path.clone(),
                    });
                    summaries.push(format!(
                        "Archived → {}",
                        archive_path.file_name().unwrap_or_default().to_string_lossy()
                    ));
                    if *remove_original {
                        match move_to_trash(&current_path, ctx.trash) {
                            Ok((tf, ti)) => undo_records.push(UndoRecord::Trashed {
                                original: current_path.clone(),
                                trash_file: tf,
                                trash_info: ti,
                            }),
                            Err(e) => {
                                error = Some(format!("Archived, but failed to trash original: {e}"));
                                break;
                            }
                        }
                    }
                    current_path = archive_path;
                }
                Err(e) => {
                    error = Some(format!("Archive failed: {e}"));
                    break;
                }
            },
            Action::Unarchive { remove_archive } => match extract_archive(&current_path) {
                Ok(out_dir) => {
                    undo_records.push(UndoRecord::Created {
                        path: out_dir.clone(),
                    });
                    summaries.push(format!(
                        "Extracted → {}",
                        out_dir.file_name().unwrap_or_default().to_string_lossy()
                    ));
                    if *remove_archive {
                        match move_to_trash(&current_path, ctx.trash) {
                            Ok((tf, ti)) => undo_records.push(UndoRecord::Trashed {
                                original: current_path.clone(),
                                trash_file: tf,
                                trash_info: ti,
                            }),
                            Err(e) => {
                                error = Some(format!("Extracted, but failed to trash archive: {e}"));
                                break;
                            }
                        }
                    }
                    current_path = out_dir;
                }
                Err(e) => {
                    error = Some(format!("Unarchive failed: {e}"));
                    break;
                }
            },
            Action::RunShellScript { command } => {
                let mut cmd = Command::new("sh");
                cmd.arg("-c")
                    .arg(command)
                    .env("FILBERT_FILE", &current_path)
                    .env("FILBERT_NAME", &meta.full_name)
                    .env("FILBERT_STEM", &meta.stem)
                    .env("FILBERT_EXT", &meta.extension)
                    .env(
                        "FILBERT_DIR",
                        current_path.parent().unwrap_or_else(|| Path::new(".")),
                    )
                    .env("FILBERT_RULE", ctx.rule_name);
                let status = crate::metadata::run_command_with_timeout(
                    cmd,
                    Duration::from_secs(30),
                    64 * 1024,
                );
                match status {
                    Ok(out) if out.status.success() => {
                        summaries.push("Ran shell script".into());
                    }
                    Ok(out) => {
                        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                        error = Some(format!(
                            "Shell script exited {}: {}",
                            out.status.code().unwrap_or(-1),
                            stderr
                        ));
                        break;
                    }
                    Err(e) => {
                        error = Some(format!("Shell script failed: {e}"));
                        break;
                    }
                }
            }
            Action::OpenWithDefault => {
                let mut cmd = Command::new("xdg-open");
                cmd.arg(&current_path);
                match crate::metadata::spawn_and_reap(cmd) {
                    Ok(()) => summaries.push("Opened with default app".into()),
                    Err(e) => {
                        error = Some(format!("xdg-open failed: {e}"));
                        break;
                    }
                }
            }
            Action::OpenWithApp { app } => {
                let mut cmd = Command::new(app);
                cmd.arg(&current_path);
                match crate::metadata::spawn_and_reap(cmd) {
                    Ok(()) => summaries.push(format!("Opened with {app}")),
                    Err(e) => {
                        error = Some(format!("Failed to open with {app}: {e}"));
                        break;
                    }
                }
            }
            Action::Notify { title, body } => {
                let rendered_title = expand_template(title, &tpl_ctx);
                let rendered_body = expand_template(body, &tpl_ctx);
                if ctx.notifications_enabled {
                    send_notification(&rendered_title, &rendered_body);
                }
                summaries.push(format!("Notified: {rendered_title}"));
            }
        }
    }

    ActionExecOutcome {
        final_path: current_path,
        summaries,
        undo_records,
        continue_matching,
        ignored,
        descend_subfolders,
        skipped,
        error,
    }
}

pub fn expand_path_template(path: &Path, ctx: &TemplateContext<'_>) -> PathBuf {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("~/") {
        dirs::home_dir()
            .unwrap_or_default()
            .join(expand_template_safe_path(rest, ctx))
    } else if trimmed == "~" {
        dirs::home_dir().unwrap_or_default()
    } else if trimmed.starts_with('/') {
        PathBuf::from(expand_template_safe_path(trimmed, ctx))
    } else {
        // Bare relative paths typed into Move/Copy (e.g. "Movies" or "Documents/Receipts")
        // anchor under $HOME rather than the daemon's working directory.
        dirs::home_dir()
            .unwrap_or_default()
            .join(expand_template_safe_path(trimmed, ctx))
    }
}

/// Find the deepest existing ancestor of `path` and canonicalize it.
pub fn canonicalize_deepest_existing_ancestor(path: &Path) -> io::Result<PathBuf> {
    let mut cur = path;
    loop {
        if cur.exists() || cur.symlink_metadata().is_ok() {
            return fs::canonicalize(cur);
        }
        match cur.parent() {
            Some(p) if !p.as_os_str().is_empty() => cur = p,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "No existing ancestor directory found",
                ))
            }
        }
    }
}

/// Verify that canonicalizing the deepest existing ancestor of `target` stays within
/// `canonical_base` (blocking symlink escapes such as `~/Documents/link -> ~/.ssh`).
pub fn verify_canonical_within(target: &Path, allowed_base: &Path) -> Result<(), String> {
    let Ok(base_canon) = fs::canonicalize(allowed_base) else {
        // Base directory itself doesn't exist yet; check its deepest existing ancestor
        // is not escaping via a symlink if target has an existing symlink segment.
        return Ok(());
    };
    let target_canon = canonicalize_deepest_existing_ancestor(target)
        .map_err(|e| format!("Cannot resolve destination path: {e}"))?;
    if !target_canon.starts_with(&base_canon) {
        return Err(format!(
            "Destination resolves outside allowed directory via symlink ({})",
            target_canon.display()
        ));
    }
    Ok(())
}

/// Execution-time symlink escape guard for `Action::Move` / `Action::Copy`.
/// Ensures that after expanding tokens, the destination cannot escape outside the
/// top-level user directory (or the static base prefix of the configured destination)
/// via an intermediate symlink (e.g. `~/Documents/link -> ~/.ssh`).
pub fn verify_dest_within_static_base(template_dest: &Path, expanded: &Path) -> Result<(), String> {
    // Reject any `..` component in the expanded path.
    if expanded
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("Destination path contains '..' traversal.".into());
    }

    let raw = template_dest.to_string_lossy();
    let trimmed = raw.trim();
    let home = dirs::home_dir();

    // If the destination is under `~/`, `$HOME/`, or a relative home subpath, anchor the containment
    // boundary at the first directory under `$HOME` (e.g. `~/Documents`) so an intermediate symlink
    // such as `~/Documents/link -> ~/.ssh` is caught even when the rule stores an absolute path.
    let static_prefix = if let Some(rest) = trimmed.strip_prefix("~/") {
        let static_part = rest.split('{').next().unwrap_or("");
        let mut prefix = home.unwrap_or_default();
        for comp in Path::new(static_part).components() {
            if let std::path::Component::Normal(s) = comp {
                prefix.push(s);
                break;
            }
        }
        prefix
    } else if !trimmed.starts_with('/') && trimmed != "~" {
        let static_part = trimmed.split('{').next().unwrap_or("");
        let mut prefix = home.unwrap_or_default();
        for comp in Path::new(static_part).components() {
            if let std::path::Component::Normal(s) = comp {
                prefix.push(s);
                break;
            }
        }
        prefix
    } else if let Some(ref h) = home {
        let static_part = trimmed.split('{').next().unwrap_or("");
        let static_path = Path::new(static_part);
        if let Ok(rel) = static_path.strip_prefix(h) {
            let mut prefix = h.clone();
            for comp in rel.components() {
                if let std::path::Component::Normal(s) = comp {
                    prefix.push(s);
                    break;
                }
            }
            prefix
        } else {
            let mut p = PathBuf::from(static_part);
            if trimmed.contains('{') && !static_part.ends_with('/') {
                p.pop();
            }
            p
        }
    } else {
        let static_part = trimmed.split('{').next().unwrap_or("");
        let mut p = PathBuf::from(static_part);
        if trimmed.contains('{') && !static_part.ends_with('/') {
            p.pop();
        }
        p
    };

    if static_prefix.as_os_str().is_empty() || static_prefix == Path::new("/") {
        return Ok(());
    }

    verify_canonical_within(expanded, &static_prefix)
}

enum MoveResult {
    Moved(PathBuf),
    Copied(PathBuf),
    TrashedDuplicate { tf: PathBuf, ti: PathBuf },
    Skipped,
}

enum CollisionOutcome {
    Proceed(PathBuf),
    TrashedDuplicate { tf: PathBuf, ti: PathBuf },
    Skip,
}

fn move_or_copy_to_dir(
    src: &Path,
    dest_dir: &Path,
    policy: CollisionPolicy,
    is_copy: bool,
    trash: &TrashPaths,
) -> io::Result<MoveResult> {
    fs::create_dir_all(dest_dir)?;
    let name = src
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Missing filename"))?;
    let target_candidate = dest_dir.join(name);

    // Avoid no-op move onto itself.
    if target_candidate == src {
        return Ok(MoveResult::Skipped);
    }

    match resolve_collision(src, &target_candidate, policy, trash)? {
        CollisionOutcome::Skip => Ok(MoveResult::Skipped),
        CollisionOutcome::TrashedDuplicate { tf, ti } => {
            Ok(MoveResult::TrashedDuplicate { tf, ti })
        }
        CollisionOutcome::Proceed(final_target) => {
            if is_copy {
                if src.is_dir() {
                    copy_dir_recursive(src, &final_target)?;
                } else {
                    fs::copy(src, &final_target)?;
                }
                Ok(MoveResult::Copied(final_target))
            } else {
                move_path_any_fs(src, &final_target)?;
                Ok(MoveResult::Moved(final_target))
            }
        }
    }
}

fn resolve_collision(
    src: &Path,
    candidate: &Path,
    policy: CollisionPolicy,
    trash: &TrashPaths,
) -> io::Result<CollisionOutcome> {
    if !candidate.exists() {
        return Ok(CollisionOutcome::Proceed(candidate.to_path_buf()));
    }
    match policy {
        CollisionPolicy::Skip => Ok(CollisionOutcome::Skip),
        CollisionPolicy::Replace => {
            if candidate.is_dir() {
                fs::remove_dir_all(candidate)?;
            } else {
                fs::remove_file(candidate)?;
            }
            Ok(CollisionOutcome::Proceed(candidate.to_path_buf()))
        }
        CollisionPolicy::Rename => Ok(CollisionOutcome::Proceed(unique_path(candidate))),
        CollisionPolicy::TrashIfDuplicate => {
            if files_are_identical(src, candidate) {
                let (tf, ti) = move_to_trash(src, trash)?;
                Ok(CollisionOutcome::TrashedDuplicate { tf, ti })
            } else {
                Ok(CollisionOutcome::Proceed(unique_path(candidate)))
            }
        }
    }
}

fn unique_path(candidate: &Path) -> PathBuf {
    let parent = candidate.parent().unwrap_or_else(|| Path::new("."));
    let full = candidate
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let (stem, ext) = crate::metadata::split_compound_name(&full, candidate.is_dir());

    let mut i = 2u64;
    loop {
        let next_name = if ext.is_empty() {
            format!("{stem} ({i})")
        } else {
            format!("{stem} ({i}).{ext}")
        };
        let next = parent.join(next_name);
        if !next.exists() {
            return next;
        }
        i += 1;
    }
}

pub fn files_are_identical(a: &Path, b: &Path) -> bool {
    let (Ok(ma), Ok(mb)) = (fs::metadata(a), fs::metadata(b)) else {
        return false;
    };
    if !ma.is_file() || !mb.is_file() || ma.len() != mb.len() {
        return false;
    }
    let (Ok(ha), Ok(hb)) = (sha256_file(a), sha256_file(b)) else {
        return false;
    };
    ha == hb
}

fn sha256_file(path: &Path) -> io::Result<[u8; 32]> {
    let mut f = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().into())
}

fn create_archive(src: &Path, format: ArchiveFormat) -> io::Result<PathBuf> {
    let parent = src.parent().unwrap_or_else(|| Path::new("."));
    let name = src
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let out_path = unique_path(&parent.join(format!("{name}.{}", format.extension())));

    match format {
        ArchiveFormat::Zip => {
            let file = fs::File::create(&out_path)?;
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            if src.is_dir() {
                for entry in WalkDir::new(src).into_iter().filter_map(|e| e.ok()) {
                    let p = entry.path();
                    let rel = p.strip_prefix(parent).unwrap_or(p);
                    let rel_str = rel.to_string_lossy().to_string();
                    if p.is_dir() {
                        zip.add_directory(format!("{rel_str}/"), options)
                            .map_err(io::Error::other)?;
                    } else {
                        zip.start_file(rel_str, options)
                            .map_err(io::Error::other)?;
                        let mut f = fs::File::open(p)?;
                        io::copy(&mut f, &mut zip)?;
                    }
                }
            } else {
                zip.start_file(name, options).map_err(io::Error::other)?;
                let mut f = fs::File::open(src)?;
                io::copy(&mut f, &mut zip)?;
            }
            zip.finish().map_err(io::Error::other)?;
        }
        ArchiveFormat::TarGz => {
            let file = fs::File::create(&out_path)?;
            let enc = GzEncoder::new(file, Compression::default());
            let mut builder = tar::Builder::new(enc);
            if src.is_dir() {
                builder.append_dir_all(&name, src)?;
            } else {
                builder.append_path_with_name(src, &name)?;
            }
            let enc = builder.into_inner()?;
            enc.finish()?;
        }
    }

    Ok(out_path)
}

pub const MAX_EXTRACT_ENTRIES: usize = 10_000;
pub const MAX_EXTRACT_TOTAL_BYTES: u64 = 1024 * 1024 * 1024; // 1 GiB uncompressed cap

fn sanitize_archive_entry_relpath(raw: &Path) -> Option<PathBuf> {
    let mut clean = PathBuf::new();
    for comp in raw.components() {
        match comp {
            std::path::Component::Normal(seg) => clean.push(seg),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir
            | std::path::Component::RootDir
            | std::path::Component::Prefix(_) => return None,
        }
    }
    if clean.as_os_str().is_empty() {
        None
    } else {
        Some(clean)
    }
}

fn copy_capped_archive_entry<R: Read>(
    reader: R,
    target: &Path,
    total_bytes: &mut u64,
) -> io::Result<()> {
    let remaining = MAX_EXTRACT_TOTAL_BYTES.saturating_sub(*total_bytes);
    let mut out = fs::File::create(target)?;
    let mut limited = reader.take(remaining.saturating_add(1));
    let written = io::copy(&mut limited, &mut out)?;
    *total_bytes = total_bytes.saturating_add(written);
    if *total_bytes > MAX_EXTRACT_TOTAL_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Archive exceeds 1 GiB uncompressed extraction safety limit",
        ));
    }
    Ok(())
}

fn unpack_tar_bounded<R: Read>(archive: &mut tar::Archive<R>, out_dir: &Path) -> io::Result<()> {
    let mut total_bytes = 0u64;
    let mut count = 0usize;
    for entry_res in archive.entries()? {
        count += 1;
        if count > MAX_EXTRACT_ENTRIES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Archive exceeds {MAX_EXTRACT_ENTRIES}-entry safety limit"),
            ));
        }
        let entry = entry_res?;
        let entry_type = entry.header().entry_type();
        // Skip symlinks, hardlinks, FIFOs, and device nodes so extracted trees stay inert.
        if entry_type.is_symlink() || entry_type.is_hard_link() {
            continue;
        }
        let entry_path = entry.path()?.into_owned();
        let Some(rel) = sanitize_archive_entry_relpath(&entry_path) else {
            continue;
        };
        let target = out_dir.join(rel);
        if entry_type.is_dir() {
            fs::create_dir_all(&target)?;
        } else if entry_type.is_file() {
            if let Some(p) = target.parent() {
                fs::create_dir_all(p)?;
            }
            copy_capped_archive_entry(entry, &target, &mut total_bytes)?;
        }
    }
    Ok(())
}

pub fn extract_archive(src: &Path) -> io::Result<PathBuf> {
    let parent = src.parent().unwrap_or_else(|| Path::new("."));
    let full = src
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let (stem, ext) = crate::metadata::split_compound_name(&full, false);
    let ext_lower = ext.to_lowercase();
    let out_dir = unique_path(&parent.join(&stem));
    fs::create_dir_all(&out_dir)?;

    let res: io::Result<()> = (|| match ext_lower.as_str() {
        "zip" => {
            let file = fs::File::open(src)?;
            let mut archive = zip::ZipArchive::new(file).map_err(io::Error::other)?;
            if archive.len() > MAX_EXTRACT_ENTRIES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Archive exceeds {MAX_EXTRACT_ENTRIES}-entry safety limit"),
                ));
            }
            let mut total_bytes = 0u64;
            for i in 0..archive.len() {
                let entry = archive.by_index(i).map_err(io::Error::other)?;
                if entry.is_symlink() {
                    continue;
                }
                let Some(enclosed) = entry.enclosed_name() else {
                    continue;
                };
                let Some(rel) = sanitize_archive_entry_relpath(&enclosed) else {
                    continue;
                };
                let target = out_dir.join(rel);
                if entry.is_dir() {
                    fs::create_dir_all(&target)?;
                } else {
                    if let Some(p) = target.parent() {
                        fs::create_dir_all(p)?;
                    }
                    copy_capped_archive_entry(entry, &target, &mut total_bytes)?;
                }
            }
            Ok(())
        }
        "tar.gz" | "tgz" => {
            let file = fs::File::open(src)?;
            let dec = GzDecoder::new(file);
            let mut archive = tar::Archive::new(dec);
            unpack_tar_bounded(&mut archive, &out_dir)
        }
        "tar" => {
            let file = fs::File::open(src)?;
            let mut archive = tar::Archive::new(file);
            unpack_tar_bounded(&mut archive, &out_dir)
        }
        _ => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("Unsupported archive format: .{ext_lower}"),
        )),
    })();

    if let Err(e) = res {
        let _ = fs::remove_dir_all(&out_dir);
        return Err(e);
    }

    Ok(out_dir)
}

/// Send a non-blocking Freedesktop desktop notification via `notify-send`.
pub fn send_notification(title: &str, body: &str) {
    let mut cmd = Command::new("notify-send");
    cmd.arg("--app-name=Filbert")
        .arg("--icon=io.github.mikegofficial.Filbert")
        .arg(title)
        .arg(body);
    let _ = crate::metadata::spawn_and_reap(cmd);
}
