//! File operations that target the explorer selection or the active document.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::explorer::DELETE_BACKUP_PREFIX;
use crate::input::{PromptKind, PromptState};
use crate::state::{Focus, InputMode};

use super::{App, same_path};

/// Keep enough deletions for a useful undo stack without holding the disk
/// forever. Dropping an entry deletes its temporary backup directory.
const MAX_DELETED: usize = 16;

pub(crate) struct DeletedEntry {
    original: PathBuf,
    backup: PathBuf,
    _directory: tempfile::TempDir,
}

/// Move a deleted entry into a temporary directory on the same filesystem.
/// The system temp directory is preferred; when it is on another filesystem the
/// backup directory is created beside the entry instead of copying its data.
fn stash_deleted(path: &Path) -> Result<DeletedEntry> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::InvalidPath(path.to_path_buf()))?;
    let name = path
        .file_name()
        .ok_or_else(|| Error::InvalidPath(path.to_path_buf()))?;

    if let Ok(directory) = tempfile::Builder::new()
        .prefix(DELETE_BACKUP_PREFIX)
        .tempdir()
    {
        let backup = directory.path().join(name);
        match std::fs::rename(path, &backup) {
            Ok(()) => {
                return Ok(DeletedEntry {
                    original: path.to_path_buf(),
                    backup,
                    _directory: directory,
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::CrossesDevices => {}
            Err(error) => return Err(Error::io("delete", path, error)),
        }
    }

    let directory = tempfile::Builder::new()
        .prefix(DELETE_BACKUP_PREFIX)
        .tempdir_in(parent)
        .map_err(|error| Error::io("delete", path, error))?;
    let backup = directory.path().join(name);
    std::fs::rename(path, &backup).map_err(|error| Error::io("delete", path, error))?;
    Ok(DeletedEntry {
        original: path.to_path_buf(),
        backup,
        _directory: directory,
    })
}

/// The canonical form of a path whose tail may no longer exist: the nearest
/// existing ancestor is resolved and the rest is re-appended. A rename makes
/// the entry itself, and everything below it, unresolvable.
fn resolve_entry(path: &Path) -> PathBuf {
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    let mut current = path;
    loop {
        if let Ok(canonical) = current.canonicalize() {
            let mut resolved = canonical;
            for part in missing.iter().rev() {
                resolved.push(part);
            }
            return resolved;
        }
        let Some(name) = current.file_name() else {
            break;
        };
        missing.push(name.to_os_string());
        match current.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => current = parent,
            _ => break,
        }
    }
    path.to_path_buf()
}

/// `base.join("")` leaves a trailing separator; a buffer path must not have one.
fn join_rest(base: &Path, rest: &Path) -> PathBuf {
    if rest.as_os_str().is_empty() {
        base.to_path_buf()
    } else {
        base.join(rest)
    }
}

fn resolve_destination_dir(root: &Path, raw: &str) -> std::result::Result<PathBuf, String> {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let raw = raw.trim();
    let candidate = if raw.is_empty() {
        root.clone()
    } else {
        let path = Path::new(raw);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            root.join(path)
        }
    };
    let directory = candidate
        .canonicalize()
        .map_err(|error| format!("resolve {raw}: {error}"))?;
    if !directory.starts_with(&root) {
        return Err(format!("destination outside workspace: {raw}"));
    }
    if !directory.is_dir() {
        return Err(format!("not a directory: {raw}"));
    }
    Ok(directory)
}

impl App {
    /// Path acted on by file operations. The explorer drives when it has focus;
    /// otherwise the active document wins, with the explorer row as a fallback.
    fn file_operation_path(&self) -> Option<PathBuf> {
        if matches!(self.state.focus, Focus::Explorer) {
            return self
                .state
                .explorer
                .selected_row()
                .map(|row| row.path.clone());
        }
        self.state
            .active_document()
            .and_then(|document| document.path.clone())
            .or_else(|| {
                self.state
                    .explorer
                    .selected_row()
                    .map(|row| row.path.clone())
            })
    }

    pub(crate) fn duplicate_file(&mut self) -> Result<()> {
        let Some(path) = self.file_operation_path() else {
            self.notify("no file selected");
            return Ok(());
        };
        if path.is_dir() {
            self.notify("select a file to duplicate");
            return Ok(());
        }
        if self.state.documents.values().any(|document| {
            document.dirty
                && document
                    .path
                    .as_deref()
                    .is_some_and(|open| same_path(open, &path))
        }) {
            self.notify("save the file before duplicating");
            return Ok(());
        }
        let target = self.state.explorer.duplicate(&path)?;
        self.notify(format!("duplicated to {}", target.display()));
        Ok(())
    }

    pub(crate) fn open_copy_file_to(&mut self) {
        let Some(path) = self.file_operation_path() else {
            self.notify("no file selected");
            return;
        };
        if path.is_dir() {
            self.notify("select a file to copy");
            return;
        }
        let root = self.state.explorer.root.clone();
        let parent = path.parent().unwrap_or(&root);
        let relative = parent
            .strip_prefix(&root)
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        let mut prompt = PromptState::new(PromptKind::CopyFileTo);
        prompt.set_input(if relative.is_empty() {
            ".".to_string()
        } else {
            relative
        });
        self.state.mode = InputMode::Prompt(prompt);
        self.dirty = true;
    }

    pub(crate) fn copy_file_to(&mut self, destination: &str) -> Result<()> {
        let Some(source) = self.file_operation_path() else {
            self.notify("no file selected");
            return Ok(());
        };
        if source.is_dir() {
            self.notify("select a file to copy");
            return Ok(());
        }
        if self.state.documents.values().any(|document| {
            document.dirty
                && document
                    .path
                    .as_deref()
                    .is_some_and(|open| same_path(open, &source))
        }) {
            self.notify("save the file before copying");
            return Ok(());
        }
        let destination = match resolve_destination_dir(&self.state.explorer.root, destination) {
            Ok(path) => path,
            Err(message) => {
                self.notify(message);
                return Ok(());
            }
        };
        match self.state.explorer.copy_to(&source, &destination) {
            Ok(target) => self.notify(format!("copied to {}", target.display())),
            Err(error) => self.notify(format!("copy failed: {error}")),
        }
        Ok(())
    }

    /// Delete a file or directory unless an open buffer below it has unsaved
    /// changes. The prompt shows the target, but the guard lives here so a
    /// stale prompt or a direct command cannot lose edits. The entry moves to
    /// a backup first so `undo_delete` can restore it.
    pub(crate) fn delete_target(&mut self, path: &Path) -> Result<()> {
        if let Some(name) = self.dirty_document_under(path) {
            self.notify(format!("save {name} before deleting"));
            return Ok(());
        }
        let entry = stash_deleted(path)?;
        self.deleted.push(entry);
        if self.deleted.len() > MAX_DELETED {
            self.deleted.remove(0);
        }
        self.state.explorer.forget_deleted(path);
        self.notify(format!("deleted {}", path.display()));
        Ok(())
    }

    /// Restore the most recently deleted file or directory. A path that was
    /// recreated after the delete is left alone and the entry stays undoable.
    pub(crate) fn undo_delete(&mut self) -> Result<()> {
        let Some(entry) = self.deleted.pop() else {
            self.notify("nothing to restore");
            return Ok(());
        };
        if std::fs::symlink_metadata(&entry.original).is_ok() {
            let original = entry.original.clone();
            self.deleted.push(entry);
            self.notify(format!("{} already exists", original.display()));
            return Ok(());
        }
        if let Err(error) = std::fs::rename(&entry.backup, &entry.original) {
            let original = entry.original.clone();
            self.deleted.push(entry);
            self.notify(format!(
                "restore failed for {}: {error}",
                original.display()
            ));
            return Ok(());
        }
        let original = entry.original.clone();
        self.state.explorer.refresh_selecting(&original);
        self.refresh_git_marks();
        self.notify(format!("restored {}", original.display()));
        Ok(())
    }

    pub(crate) fn dirty_document_under(&self, path: &Path) -> Option<String> {
        let resolved = resolve_entry(path);
        let is_dir = path.is_dir();
        self.state.documents.values().find_map(|document| {
            if !document.dirty {
                return None;
            }
            let open = document.path.as_deref()?;
            let below =
                same_path(open, path) || (is_dir && resolve_entry(open).starts_with(&resolved));
            below.then(|| document.display_name())
        })
    }

    /// Point open buffers at a renamed file or directory. Without this a save
    /// would write the old name back and leave the renamed file untouched.
    pub(crate) fn retarget_documents(&mut self, from: &Path, to: &Path) {
        let from_resolved = resolve_entry(from);
        let to_resolved = resolve_entry(to);
        let mut moved = 0;
        for document in self.state.documents.values_mut() {
            let Some(path) = document.path.as_deref().map(Path::to_path_buf) else {
                continue;
            };
            // Prefer the path as the buffer stored it, so the style stays
            // consistent; fall back to the canonical comparison when the two
            // differ (a symlinked temp root, for instance).
            let target = match path.strip_prefix(from) {
                Ok(rest) => Some(join_rest(to, rest)),
                Err(_) => resolve_entry(&path)
                    .strip_prefix(&from_resolved)
                    .ok()
                    .map(|rest| join_rest(&to_resolved, rest)),
            };
            let Some(target) = target else {
                continue;
            };
            // The recorded disk stamp stays: a rename preserves mtime and size,
            // so an external change the user was warned about must remain
            // flagged instead of being reset by the new path.
            document.path = Some(target);
            moved += 1;
        }
        if moved > 0 {
            self.refresh_git_marks();
        }
    }

    /// Keep other workspaces pointing at a renamed directory. Without this a
    /// nested workspace keeps a dangling root and a watcher on the old path.
    pub(crate) fn retarget_workspaces(&mut self, from: &Path, to: &Path) {
        let from_resolved = resolve_entry(from);
        let to_resolved = resolve_entry(to);
        let active = self.state.workspaces.active().id;
        let mut changed: Vec<(crate::state::WorkspaceId, PathBuf)> = Vec::new();
        for workspace in &mut self.state.workspaces.workspaces {
            if let Ok(rest) = resolve_entry(&workspace.root).strip_prefix(&from_resolved) {
                workspace.root = join_rest(&to_resolved, rest);
                changed.push((workspace.id, workspace.root.clone()));
            }
            if let Ok(rest) = resolve_entry(&workspace.terminal_dir).strip_prefix(&from_resolved) {
                workspace.terminal_dir = join_rest(&to_resolved, rest);
            }
        }
        let active_moved = changed.iter().any(|(id, _)| *id == active);
        for (id, root) in changed {
            self.replace_watcher(id, &root);
        }
        if active_moved {
            self.state.explorer.root = self.state.workspaces.active().root.clone();
            // The ignore matcher is rooted at the old directory; leaving it
            // stale makes later watcher paths look outside their root.
            self.state.explorer.refresh();
        }
    }

    pub(crate) fn copy_path(&mut self) -> Result<()> {
        let Some(path) = self.file_operation_path() else {
            self.notify("no file selected");
            return Ok(());
        };
        let text = super::absolutize(&path)?.to_string_lossy().into_owned();
        self.state.clipboard = text.clone();
        match crate::clipboard::copy_osc52(&text) {
            Some(reason) => {
                self.notify(format!("copied path to internal clipboard only ({reason})"))
            }
            None => self.notify(format!("copied path: {text}")),
        }
        Ok(())
    }

    pub(crate) fn reveal_in_terminal(&mut self) -> Result<()> {
        let Some(path) = self.file_operation_path() else {
            self.notify("no file selected");
            return Ok(());
        };
        let cwd = if path.is_dir() {
            path
        } else {
            path.parent()
                .map(Path::to_path_buf)
                .ok_or(Error::InvalidPath(path))?
        };
        self.open_terminal_at(cwd);
        Ok(())
    }
}
