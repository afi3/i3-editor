//! Workspace instruction files injected into the AI system prompt.
//!
//! The first existing file wins: `AGENTS.md`, then `CLAUDE.md`. Only the first
//! 16 KiB is read, and the file is capped again when the system prompt is built.

use std::io::Read;
use std::path::{Path, PathBuf};

pub const MAX_RULES_BYTES: u64 = 16 << 10;
pub const RULE_FILES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];
pub const MEMORY_FILE: &str = "MEMORY.md";
pub const SYSTEM_FILE: &str = "SYSTEM.md";
pub const APPEND_FILE: &str = "APPEND_SYSTEM.md";
pub const MAX_NESTED_FILES: usize = 8;
pub const MAX_NESTED_BYTES: usize = 32 << 10;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceRules {
    pub source: Option<PathBuf>,
    pub text: String,
    pub truncated: bool,
    /// Set when a rules file exists but could not be read as UTF-8.
    pub warning: Option<String>,
}

#[cfg(test)]
pub fn load(root: &Path) -> WorkspaceRules {
    load_with_user(root, true)
}

pub fn load_with_user(root: &Path, user: bool) -> WorkspaceRules {
    first_in(&search_dirs(root, user), &RULE_FILES)
}

/// Long-term notes for the workspace, with a user-level fallback.
#[cfg(test)]
pub fn load_memory(root: &Path) -> WorkspaceRules {
    load_memory_with_user(root, true)
}

pub fn load_memory_with_user(root: &Path, user: bool) -> WorkspaceRules {
    first_in(&search_dirs(root, user), &[MEMORY_FILE])
}

/// `SYSTEM.md` replaces the built-in base prompt; the workspace wins over the
/// user config directory.
#[cfg(test)]
pub fn load_system_prompt(root: &Path) -> WorkspaceRules {
    load_system_prompt_with_user(root, true)
}

pub fn load_system_prompt_with_user(root: &Path, user: bool) -> WorkspaceRules {
    first_in(&search_dirs(root, user), &[SYSTEM_FILE])
}

/// Additional instructions appended after the base/custom prompt.
#[cfg(test)]
pub fn load_append(root: &Path) -> WorkspaceRules {
    load_append_with_user(root, true)
}

pub fn load_append_with_user(root: &Path, user: bool) -> WorkspaceRules {
    first_in(&search_dirs(root, user), &[APPEND_FILE])
}

fn search_dirs(root: &Path, user: bool) -> Vec<PathBuf> {
    let mut dirs = vec![root.to_path_buf()];
    if user && let Some(config) = crate::config::config_dir() {
        dirs.push(config);
    }
    dirs
}

fn first_in(dirs: &[PathBuf], names: &[&str]) -> WorkspaceRules {
    for dir in dirs {
        for name in names {
            let path = dir.join(name);
            let is_file = std::fs::metadata(&path)
                .map(|metadata| metadata.is_file())
                .unwrap_or(false);
            if is_file {
                return read(&path);
            }
        }
    }
    WorkspaceRules::default()
}

/// `AGENTS.md`/`CLAUDE.md` from the directories between the workspace root and
/// the active file, ordered shallow to deep. The root file itself is handled by
/// `load`; this returns only nested directories.
pub fn load_nested(root: &Path, active: &Path) -> Vec<WorkspaceRules> {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let active = if active.is_dir() {
        active.to_path_buf()
    } else {
        active
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| active.to_path_buf())
    };
    let active = active.canonicalize().unwrap_or(active);
    if active == root || !active.starts_with(&root) {
        return Vec::new();
    }
    let mut dirs = Vec::new();
    let mut cursor = Some(active.as_path());
    while let Some(dir) = cursor {
        if dir == root {
            break;
        }
        if !dir.starts_with(&root) {
            break;
        }
        dirs.push(dir.to_path_buf());
        cursor = dir.parent();
    }
    dirs.reverse();
    let mut out = Vec::new();
    let mut total = 0usize;
    for dir in dirs {
        let mut found = None;
        for name in RULE_FILES {
            let path = dir.join(name);
            if std::fs::metadata(&path)
                .map(|metadata| metadata.is_file())
                .unwrap_or(false)
            {
                found = Some(read(&path));
                break;
            }
        }
        let Some(mut rules) = found else {
            continue;
        };
        let remaining = MAX_NESTED_BYTES.saturating_sub(total);
        if remaining == 0 {
            break;
        }
        if rules.text.len() > remaining {
            let mut bytes = rules.text.as_bytes()[..remaining].to_vec();
            while std::str::from_utf8(&bytes).is_err() {
                bytes.pop();
            }
            rules.text = String::from_utf8(bytes).unwrap_or_default();
            rules.truncated = true;
        }
        total = total.saturating_add(rules.text.len());
        out.push(rules);
        if out.len() >= MAX_NESTED_FILES {
            break;
        }
    }
    out
}

fn read(path: &Path) -> WorkspaceRules {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) => {
            return WorkspaceRules {
                source: Some(path.to_path_buf()),
                warning: Some(format!("{}: {error}", path.display())),
                ..WorkspaceRules::default()
            };
        }
    };
    let mut bytes = Vec::new();
    if let Err(error) = file.take(MAX_RULES_BYTES + 1).read_to_end(&mut bytes) {
        return WorkspaceRules {
            source: Some(path.to_path_buf()),
            warning: Some(format!("{}: {error}", path.display())),
            ..WorkspaceRules::default()
        };
    }
    let truncated = bytes.len() as u64 > MAX_RULES_BYTES;
    if truncated {
        bytes.truncate(MAX_RULES_BYTES as usize);
    }
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => text,
        Err(error) if truncated && error.error_len().is_none() => {
            // Only a multibyte character split by the cap is expected; a bad
            // byte in the middle of the file still deserves the warning.
            std::str::from_utf8(&bytes[..error.valid_up_to()]).unwrap_or("")
        }
        Err(_) => {
            return WorkspaceRules {
                source: Some(path.to_path_buf()),
                warning: Some(format!("{} is not valid UTF-8", path.display())),
                ..WorkspaceRules::default()
            };
        }
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    WorkspaceRules {
        source: Some(path.to_path_buf()),
        text: text.trim_end().to_string(),
        truncated,
        warning: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("i3-rules-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).expect("dir");
        dir
    }

    #[test]
    fn a_bad_byte_inside_a_large_file_still_warns() {
        let dir = temp_dir("bad-byte");
        let mut bytes = vec![b'a'; 32 * 1024];
        bytes[100] = 0xff;
        std::fs::write(dir.join("AGENTS.md"), bytes).expect("write");
        let rules = load(&dir);
        assert!(
            rules
                .warning
                .as_deref()
                .is_some_and(|warning| warning.contains("UTF-8")),
            "{:?}",
            rules.warning
        );
        assert!(rules.text.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_first_directory_and_name_wins() {
        let first = temp_dir("first-a");
        let second = temp_dir("first-b");
        std::fs::write(first.join("SYSTEM.md"), "project prompt\n").expect("project");
        std::fs::write(second.join("SYSTEM.md"), "user prompt\n").expect("user");
        let rules = first_in(&[first.clone(), second], &[SYSTEM_FILE]);
        assert_eq!(rules.text, "project prompt");
        assert!(rules.source.expect("source").starts_with(&first));
        std::fs::remove_dir_all(&first).ok();
    }

    #[test]
    fn system_and_append_files_are_read_from_the_workspace() {
        let dir = temp_dir("system");
        std::fs::write(dir.join("SYSTEM.md"), "custom base\n").expect("system");
        std::fs::write(dir.join("APPEND_SYSTEM.md"), "extra rules\n").expect("append");
        let system = load_system_prompt(&dir);
        let append = load_append(&dir);
        assert_eq!(system.text, "custom base");
        assert_eq!(append.text, "extra rules");
        assert!(system.source.expect("source").ends_with("SYSTEM.md"));
        assert!(append.source.expect("source").ends_with("APPEND_SYSTEM.md"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn nested_rules_follow_the_active_directory() {
        let dir = temp_dir("nested");
        let deep = dir.join("src").join("api");
        std::fs::create_dir_all(&deep).expect("deep");
        std::fs::write(dir.join("src").join("AGENTS.md"), "src rules\n").expect("src");
        std::fs::write(deep.join("AGENTS.md"), "api rules\n").expect("api");
        std::fs::write(dir.join("AGENTS.md"), "root rules\n").expect("root");
        let active = deep.join("mod.rs");
        std::fs::write(&active, "fn main() {}\n").expect("active");
        let nested = load_nested(&dir, &active);
        assert_eq!(nested.len(), 2);
        assert_eq!(nested[0].text, "src rules");
        assert_eq!(nested[1].text, "api rules");
        assert!(
            nested[0]
                .source
                .as_ref()
                .expect("src")
                .ends_with("src/AGENTS.md")
        );
        assert!(
            nested[1]
                .source
                .as_ref()
                .expect("api")
                .ends_with("api/AGENTS.md")
        );
        assert!(
            load_nested(&dir, &dir.join("root.rs")).is_empty(),
            "the root instructions are handled by load"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn agents_wins_over_claude() {
        let dir = temp_dir("priority");
        std::fs::write(dir.join("AGENTS.md"), "agents rules\n").expect("agents");
        std::fs::write(dir.join("CLAUDE.md"), "claude rules\n").expect("claude");
        let rules = load(&dir);
        assert_eq!(rules.text, "agents rules");
        assert!(rules.source.expect("source").ends_with("AGENTS.md"));
        assert!(!rules.truncated);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn claude_is_the_fallback() {
        let dir = temp_dir("fallback");
        std::fs::write(dir.join("CLAUDE.md"), "claude rules\n").expect("claude");
        let rules = load(&dir);
        assert_eq!(rules.text, "claude rules");
        assert!(rules.source.expect("source").ends_with("CLAUDE.md"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn oversized_rules_are_truncated_without_splitting_a_character() {
        let dir = temp_dir("truncate");
        let mut text = "a".repeat(MAX_RULES_BYTES as usize - 1);
        text.push('é');
        text.push_str("tail");
        std::fs::write(dir.join("AGENTS.md"), text).expect("rules");
        let rules = load(&dir);
        assert!(rules.truncated);
        assert_eq!(rules.text.len(), MAX_RULES_BYTES as usize - 1);
        assert!(rules.warning.is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn memory_is_loaded_independently() {
        let dir = temp_dir("memory");
        std::fs::write(dir.join("AGENTS.md"), "rules\n").expect("rules");
        std::fs::write(dir.join("MEMORY.md"), "remember this\n").expect("memory");
        let memory = load_memory(&dir);
        assert_eq!(memory.text, "remember this");
        assert!(memory.source.expect("source").ends_with("MEMORY.md"));
        assert_eq!(load(&dir).text, "rules");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn invalid_utf8_is_reported_without_text() {
        let dir = temp_dir("invalid");
        std::fs::write(dir.join("AGENTS.md"), [0xff, 0xfe]).expect("rules");
        let rules = load(&dir);
        assert!(rules.text.is_empty());
        assert!(rules.warning.expect("warning").contains("UTF-8"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
