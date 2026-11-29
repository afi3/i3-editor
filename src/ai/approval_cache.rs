//! Persistent approval grants keyed by server, tool, and exact target.
//!
//! The file is JSON under the config directory with owner-only permissions.
//! Grants are only written after an explicit `A` at an approval prompt;
//! restricted folders still prompt regardless of the cache.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const VERSION: u8 = 1;
const FILE: &str = "approval_grants.json";

#[derive(Default, Deserialize, Serialize)]
struct Cache {
    #[serde(default = "default_version")]
    version: u8,
    #[serde(default)]
    grants: Vec<String>,
}

fn default_version() -> u8 {
    VERSION
}

fn path() -> Option<PathBuf> {
    crate::config::config_dir().map(|dir| dir.join(FILE))
}

pub fn load() -> BTreeSet<String> {
    let Some(path) = path() else {
        return BTreeSet::new();
    };
    load_from(&path)
}

pub fn save(grants: &BTreeSet<String>) -> Result<(), String> {
    let path = path().ok_or_else(|| "config directory is unavailable".to_string())?;
    save_to(&path, grants)
}

pub fn clear() -> Result<(), String> {
    if let Some(path) = path()
        && path.exists()
    {
        std::fs::remove_file(&path)
            .map_err(|error| format!("remove {}: {error}", path.display()))?;
    }
    Ok(())
}

fn load_from(path: &Path) -> BTreeSet<String> {
    let Ok(bytes) = std::fs::read(path) else {
        return BTreeSet::new();
    };
    let Ok(cache) = serde_json::from_slice::<Cache>(&bytes) else {
        return BTreeSet::new();
    };
    if cache.version != VERSION {
        return BTreeSet::new();
    }
    cache
        .grants
        .into_iter()
        .filter(|grant| valid_grant(grant))
        .collect()
}

fn save_to(path: &Path, grants: &BTreeSet<String>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("approval dir: {error}"))?;
    }
    let cache = Cache {
        version: VERSION,
        grants: grants.iter().cloned().collect(),
    };
    let bytes = serde_json::to_vec_pretty(&cache).map_err(|error| error.to_string())?;
    crate::editor::document::write_atomic(path, &bytes)
        .map_err(|error| format!("save approvals: {error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn valid_grant(grant: &str) -> bool {
    !grant.is_empty() && grant.len() <= 1024 && !grant.contains('\n') && !grant.contains('\r')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("i3-approvals-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        dir
    }

    #[test]
    fn grants_round_trip_and_invalid_entries_are_dropped() {
        let dir = temp_dir("roundtrip");
        let path = dir.join(FILE);
        let mut grants = BTreeSet::new();
        grants.insert(crate::ai::approval::grant_key(
            "native",
            "edit_file",
            Some("/tmp/a.rs"),
        ));
        grants.insert(crate::ai::approval::grant_key("mock", "read", None));
        save_to(&path, &grants).expect("save");
        assert_eq!(load_from(&path), grants);

        let bad = r#"{"version":1,"grants":["ok","bad\nvalue",""]}"#;
        std::fs::write(&path, bad).expect("bad");
        let loaded = load_from(&path);
        assert_eq!(loaded.len(), 1);
        assert!(loaded.contains("ok"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn another_version_is_ignored() {
        let dir = temp_dir("version");
        let path = dir.join(FILE);
        std::fs::write(&path, r#"{"version":99,"grants":["x"]}"#).expect("write");
        assert!(load_from(&path).is_empty());
        std::fs::remove_dir_all(dir).ok();
    }
}
