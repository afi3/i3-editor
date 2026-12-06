//! Workspace skill discovery.
//!
//! A skill is `skills/<name>/SKILL.md` beside the workspace root, with
//! `.agents/skills/` and `.claude/skills/` as fallback roots in that order.
//! Only the frontmatter name/description enters the prompt; the body stays on
//! disk and is read through `native/read_file` when the model needs it.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Skill roots in precedence order. The first skill with a given name wins.
pub const SKILL_DIRS: [&str; 3] = ["skills", ".agents/skills", ".claude/skills"];
/// Only the header is read for discovery; the body is read on demand.
pub const MAX_SKILL_HEADER_BYTES: u64 = 8 << 10;
const MAX_SKILLS: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

type Fingerprint = Vec<(PathBuf, Option<(u64, SystemTime)>)>;

struct Cached {
    fingerprint: Fingerprint,
    skills: Vec<Skill>,
}

static CACHE: OnceLock<Mutex<HashMap<PathBuf, Cached>>> = OnceLock::new();

pub fn load(root: &Path) -> Vec<Skill> {
    let key = root.to_path_buf();
    let fingerprint = candidates(&key);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(cache) = cache.lock()
        && let Some(entry) = cache.get(&key)
        && entry.fingerprint == fingerprint
    {
        return entry.skills.clone();
    }
    let skills = discover(&fingerprint);
    if let Ok(mut cache) = cache.lock() {
        cache.insert(
            key,
            Cached {
                fingerprint,
                skills: skills.clone(),
            },
        );
    }
    skills
}

fn candidates(root: &Path) -> Fingerprint {
    SKILL_DIRS
        .iter()
        .flat_map(|dir| dir_candidates(root, dir))
        .collect()
}

fn dir_candidates(root: &Path, dir: &str) -> Fingerprint {
    let Ok(entries) = fs::read_dir(root.join(dir)) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    paths.sort();
    paths
        .into_iter()
        .filter_map(|path| {
            let file = path.join("SKILL.md");
            let metadata = fs::metadata(&file).ok()?;
            if !metadata.is_file() {
                return None;
            }
            let modified = metadata.modified().unwrap_or(UNIX_EPOCH);
            Some((file, Some((metadata.len(), modified))))
        })
        .collect()
}

fn discover(candidates: &[(PathBuf, Option<(u64, SystemTime)>)]) -> Vec<Skill> {
    let mut skills = Vec::new();
    let mut seen = BTreeSet::new();
    for (file, _) in candidates {
        if skills.len() >= MAX_SKILLS {
            break;
        }
        let Some(text) = read_header(file) else {
            continue;
        };
        let fallback = file
            .parent()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (name, description) = parse(&text, &fallback);
        if name.is_empty() || !seen.insert(name.clone()) {
            continue;
        }
        skills.push(Skill {
            name,
            description,
            path: file.clone(),
        });
    }
    skills
}

fn read_header(path: &Path) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_SKILL_HEADER_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let truncated = bytes.len() as u64 > MAX_SKILL_HEADER_BYTES;
    if truncated {
        bytes.truncate(MAX_SKILL_HEADER_BYTES as usize);
    }
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => text,
        Err(error) if truncated && error.error_len().is_none() => {
            std::str::from_utf8(&bytes[..error.valid_up_to()]).ok()?
        }
        Err(_) => return None,
    };
    Some(text.strip_prefix('\u{feff}').unwrap_or(text).to_string())
}

/// Metadata block for the dynamic system prompt. An empty list adds nothing.
pub fn block(skills: &[Skill]) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let mut text = String::from(
        "<available_skills>\n\
         Skills live in the workspace. Read a skill with native/read_file when its description matches the task.\n",
    );
    for skill in skills {
        text.push_str(&format!(
            "- {}: {} ({})\n",
            skill.name,
            skill.description,
            skill.path.display()
        ));
    }
    text.push_str("</available_skills>");
    text
}

pub fn discover_block(root: &Path) -> String {
    block(&load(root))
}

/// Directory installed skills are copied into, relative to the workspace root.
pub const INSTALL_DIR: &str = "skills";

/// Copy a skill directory (or a path to its `SKILL.md`) into `skills/<name>`.
/// A `https://github.com/...` URL is downloaded through `curl` first. The
/// destination must not exist yet, so an install never overwrites a skill.
pub fn install(root: &Path, raw: &str) -> Result<String, String> {
    let source = resolve_source(root, raw)?;
    install_directory(root, &source.directory, &source.label)
}

/// Metadata written beside an installed `SKILL.md`; update reads it to repeat
/// the original local path or GitHub URL.
const SOURCE_FILE: &str = ".i3-skill-source";

struct ResolvedSource {
    directory: PathBuf,
    label: String,
    _scratch: Option<tempfile::TempDir>,
}

fn resolve_source(root: &Path, raw: &str) -> Result<ResolvedSource, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("skill path is empty".to_string());
    }
    if raw.starts_with("https://github.com/") {
        return resolve_github(raw);
    }
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return Err("only https://github.com/... URLs are supported".to_string());
    }
    let candidate = Path::new(raw);
    let source = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    };
    let source = fs::canonicalize(&source)
        .map_err(|error| format!("resolve skill {}: {error}", source.display()))?;
    let source = if source.is_file() {
        if source.file_name() != Some(std::ffi::OsStr::new("SKILL.md")) {
            return Err(format!(
                "skill source must be a directory or SKILL.md: {}",
                source.display()
            ));
        }
        source
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| "skill source has no parent".to_string())?
    } else if source.is_dir() {
        source
    } else {
        return Err(format!("not a skill directory: {}", source.display()));
    };
    Ok(ResolvedSource {
        label: source.to_string_lossy().into_owned(),
        directory: source,
        _scratch: None,
    })
}

fn install_directory(root: &Path, source: &Path, label: &str) -> Result<String, String> {
    if !source.join("SKILL.md").is_file() {
        return Err(format!(
            "skill directory has no SKILL.md: {}",
            source.display()
        ));
    }
    let fallback = source
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("invalid skill directory name: {}", source.display()))?;
    // Prefer the declared name so `install` creates `skills/rust-review` even
    // when the source checkout has a different folder name.
    let declared = read_header(&source.join("SKILL.md"))
        .map(|text| parse(&text, fallback).0)
        .unwrap_or_default();
    let folder = [declared.as_str(), fallback]
        .into_iter()
        .find(|name| {
            !name.is_empty()
                && *name != "."
                && *name != ".."
                && !name.contains('/')
                && !name.contains('\\')
        })
        .ok_or_else(|| format!("invalid skill name: {}", source.display()))?;

    let root = fs::canonicalize(root).map_err(|error| format!("workspace root: {error}"))?;
    let skills_dir = root.join(INSTALL_DIR);
    fs::create_dir_all(&skills_dir)
        .map_err(|error| format!("create {}: {error}", skills_dir.display()))?;
    let skills_dir = fs::canonicalize(&skills_dir)
        .map_err(|error| format!("resolve {}: {error}", skills_dir.display()))?;
    if !skills_dir.starts_with(&root) {
        return Err(format!("{} is outside the workspace", skills_dir.display()));
    }
    let destination = skills_dir.join(folder);
    if fs::symlink_metadata(&destination).is_ok() {
        return Err(format!("{} already exists", destination.display()));
    }
    if let Err(error) = copy_tree(source, &destination) {
        let _ = fs::remove_dir_all(&destination);
        return Err(error);
    }
    if let Err(error) = fs::write(destination.join(SOURCE_FILE), label) {
        let _ = fs::remove_dir_all(&destination);
        return Err(format!("write skill source: {error}"));
    }

    // Discovery applies frontmatter names and precedence. If the new skill is
    // shadowed by an existing name, undo the copy instead of leaving a skill
    // that the AI can never see.
    let installed = load(&root)
        .into_iter()
        .find(|skill| skill.path == destination.join("SKILL.md"));
    match installed {
        Some(skill) => Ok(skill.name),
        None => {
            let _ = fs::remove_dir_all(&destination);
            Err("skill name is empty or already in use".to_string())
        }
    }
}

/// The recorded source for an installed skill, if it was installed by
/// `skill_install`. Manually copied skills have no metadata.
pub fn source(root: &Path, name: &str) -> Option<String> {
    let skill = load(root).into_iter().find(|skill| skill.name == name)?;
    let path = skill.path.parent()?.join(SOURCE_FILE);
    let raw = fs::read_to_string(path).ok()?;
    let raw = raw.trim();
    (!raw.is_empty()).then(|| raw.to_string())
}

/// Re-run the recorded install source and replace the skill directory. The
/// old directory is kept until the new one is in place; a failed download,
/// extraction, or copy leaves the installed skill untouched.
pub fn update(root: &Path, name: &str) -> Result<String, String> {
    let root = fs::canonicalize(root).map_err(|error| format!("workspace root: {error}"))?;
    let skill = load(&root)
        .into_iter()
        .find(|skill| skill.name == name)
        .ok_or_else(|| format!("skill {name} not found"))?;
    let old_dir = skill
        .path
        .parent()
        .ok_or_else(|| format!("skill {name} has no directory"))?
        .to_path_buf();
    let raw = fs::read_to_string(old_dir.join(SOURCE_FILE))
        .map_err(|error| format!("skill {name} has no recorded source: {error}"))?;
    let source = resolve_source(&root, raw.trim())?;
    let staging = tempfile::Builder::new()
        .prefix(".i3-skill-update-")
        .tempdir_in(&root)
        .map_err(|error| format!("create skill staging: {error}"))?;
    copy_tree(&source.directory, staging.path())?;
    if !staging.path().join("SKILL.md").is_file() {
        return Err("updated source has no SKILL.md".to_string());
    }
    fs::write(staging.path().join(SOURCE_FILE), raw.trim())
        .map_err(|error| format!("write skill source: {error}"))?;

    let backup = tempfile::Builder::new()
        .prefix(".i3-skill-backup-")
        .tempdir_in(&root)
        .map_err(|error| format!("create skill backup: {error}"))?;
    let backup_dir = backup.path().join("skill");
    fs::rename(&old_dir, &backup_dir)
        .map_err(|error| format!("move old skill {} to backup: {error}", old_dir.display()))?;
    if let Err(error) = fs::rename(staging.path(), &old_dir) {
        let _ = fs::rename(&backup_dir, &old_dir);
        return Err(format!("replace skill {}: {error}", old_dir.display()));
    }
    let installed = load(&root)
        .into_iter()
        .any(|skill| skill.path == old_dir.join("SKILL.md"));
    if !installed {
        // A changed frontmatter name can collide with another root. Put the
        // old skill back instead of leaving an invisible update behind.
        let discard = tempfile::Builder::new()
            .prefix(".i3-skill-update-failed-")
            .tempdir_in(&root)
            .map_err(|error| format!("create skill rollback: {error}"))?;
        let _ = fs::rename(&old_dir, discard.path().join("new"));
        let _ = fs::rename(&backup_dir, &old_dir);
        return Err("updated skill name is empty or already in use".to_string());
    }
    Ok(name.to_string())
}

#[derive(Debug, PartialEq, Eq)]
struct GitHubSkill {
    owner: String,
    repo: String,
    reference: String,
    path: Vec<String>,
}

impl GitHubSkill {
    fn archive_url(&self) -> String {
        format!(
            "https://codeload.github.com/{}/{}/tar.gz/{}",
            self.owner, self.repo, self.reference
        )
    }
}

fn valid_github_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && segment
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
}

fn parse_github_url(url: &str) -> Result<GitHubSkill, String> {
    let url = url.split(['?', '#']).next().unwrap_or("");
    let rest = url
        .strip_prefix("https://github.com/")
        .ok_or_else(|| "only https://github.com/... URLs are supported".to_string())?;
    let mut parts = rest.split('/').filter(|part| !part.is_empty());
    let owner = parts
        .next()
        .ok_or_else(|| "GitHub URL has no owner".to_string())?
        .to_string();
    let repo = parts
        .next()
        .ok_or_else(|| "GitHub URL has no repository".to_string())?;
    let repo = repo.strip_suffix(".git").unwrap_or(repo).to_string();
    let mut reference = "HEAD".to_string();
    let mut path = Vec::new();
    if let Some(kind) = parts.next() {
        match kind {
            "tree" => {
                reference = parts
                    .next()
                    .ok_or_else(|| "tree URL has no reference".to_string())?
                    .to_string();
                path.extend(parts.map(str::to_string));
            }
            "blob" => {
                reference = parts
                    .next()
                    .ok_or_else(|| "blob URL has no reference".to_string())?
                    .to_string();
                path.extend(parts.map(str::to_string));
                if path.pop().as_deref() != Some("SKILL.md") {
                    return Err("blob URL must point at SKILL.md".to_string());
                }
            }
            _ => return Err("URL must be a repository, tree, or blob URL".to_string()),
        }
    }
    for segment in [&owner, &repo, &reference] {
        if !valid_github_segment(segment) {
            return Err(format!("invalid GitHub URL segment: {segment}"));
        }
    }
    if path.iter().any(|segment| !valid_github_segment(segment)) {
        return Err("invalid GitHub URL path".to_string());
    }
    Ok(GitHubSkill {
        owner,
        repo,
        reference,
        path,
    })
}

fn resolve_github(url: &str) -> Result<ResolvedSource, String> {
    let spec = parse_github_url(url)?;
    let scratch = tempfile::Builder::new()
        .prefix("i3-skill-download-")
        .tempdir()
        .map_err(|error| format!("create skill scratch: {error}"))?;
    let archive = scratch.path().join("skill.tar.gz");
    let output = std::process::Command::new("curl")
        .args([
            "-fsSL",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "15",
            "--max-time",
            "120",
            "--max-filesize",
            "67108864",
            "-o",
        ])
        .arg(&archive)
        .arg(spec.archive_url())
        .output()
        .map_err(|error| format!("curl is required for skill URLs: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = stderr.trim();
        return Err(format!(
            "download {}: {}",
            spec.archive_url(),
            if stderr.is_empty() {
                "no details"
            } else {
                stderr
            }
        ));
    }
    crate::update::safe_extract(&archive, scratch.path())?;
    let mut roots = fs::read_dir(scratch.path())
        .map_err(|error| format!("read downloaded skill: {error}"))?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.is_dir());
    let Some(mut source) = roots.next() else {
        return Err("downloaded archive has no skill directory".to_string());
    };
    if roots.next().is_some() {
        return Err("downloaded archive has multiple top-level directories".to_string());
    }
    for segment in spec.path {
        source.push(segment);
    }
    Ok(ResolvedSource {
        label: url.to_string(),
        directory: source,
        _scratch: Some(scratch),
    })
}

fn copy_tree(source: &Path, destination: &Path) -> Result<(), String> {
    fs::create_dir_all(destination)
        .map_err(|error| format!("create {}: {error}", destination.display()))?;
    let entries =
        fs::read_dir(source).map_err(|error| format!("read {}: {error}", source.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("read {}: {error}", source.display()))?;
        let kind = entry
            .file_type()
            .map_err(|error| format!("stat {}: {error}", entry.path().display()))?;
        let target = destination.join(entry.file_name());
        if kind.is_symlink() {
            return Err(format!(
                "skill contains a symlink: {}",
                entry.path().display()
            ));
        }
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &target)
                .map_err(|error| format!("copy {}: {error}", entry.path().display()))?;
        } else {
            return Err(format!(
                "skill contains a special file: {}",
                entry.path().display()
            ));
        }
    }
    Ok(())
}

fn parse(text: &str, fallback: &str) -> (String, String) {
    let (front, body) = split_frontmatter(text);
    let mut name = String::new();
    let mut description = String::new();
    for line in front.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim().trim_matches('"').trim_matches('\'').trim();
        match key.trim() {
            "name" => name = value.to_string(),
            "description" => description = value.to_string(),
            _ => {}
        }
    }
    if name.is_empty() {
        name = fallback.to_string();
    }
    if description.is_empty() {
        description = first_body_line(body)
            .unwrap_or_else(|| "workspace skill".to_string())
            .chars()
            .take(200)
            .collect();
    }
    (name, description)
}

fn split_frontmatter(text: &str) -> (&str, &str) {
    let Some(rest) = text.strip_prefix("---\n") else {
        return ("", text);
    };
    let Some(end) = rest.find("\n---") else {
        return ("", text);
    };
    let front = &rest[..end];
    let body_start = end + "\n---".len();
    let body = rest.get(body_start..).unwrap_or_default();
    (front, body.trim_start_matches(['\r', '\n']))
}

fn first_body_line(body: &str) -> Option<String> {
    body.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source_for(root: &Path, name: &str) -> Option<String> {
        super::source(root, name)
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("i3-skills-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        dir
    }

    #[test]
    fn frontmatter_metadata_is_listed_and_body_is_not() {
        let dir = temp_dir("frontmatter");
        let skill = dir.join("skills/rust-review");
        fs::create_dir_all(&skill).expect("skill dir");
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: rust-review\ndescription: Review Rust changes for ownership bugs\n---\n\n# Rust review\n\nSECRET BODY\n",
        )
        .expect("skill");
        let block = discover_block(&dir);
        assert!(block.contains("<available_skills>"), "{block}");
        assert!(block.contains("rust-review"), "{block}");
        assert!(block.contains("ownership bugs"), "{block}");
        assert!(!block.contains("SECRET BODY"), "{block}");
        assert!(block.contains("skills/rust-review/SKILL.md"), "{block}");
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn fallback_roots_are_scanned_in_precedence_order() {
        let dir = temp_dir("fallback-roots");
        for (root, description) in [
            ("skills", "project copy"),
            (".agents/skills", "agents copy"),
        ] {
            let skill = dir.join(root).join("shared");
            fs::create_dir_all(&skill).expect("skill dir");
            fs::write(
                skill.join("SKILL.md"),
                format!("---\nname: shared\ndescription: {description}\n---\n"),
            )
            .expect("skill");
        }
        let claude = dir.join(".claude/skills/claude-only");
        fs::create_dir_all(&claude).expect("skill dir");
        fs::write(
            claude.join("SKILL.md"),
            "---\nname: claude-only\ndescription: claude copy\n---\n",
        )
        .expect("skill");
        let skills = load(&dir);
        assert_eq!(skills.len(), 2);
        assert_eq!(skills[0].name, "shared");
        assert_eq!(skills[0].description, "project copy");
        assert_eq!(skills[1].name, "claude-only");
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_large_skill_body_is_not_needed_for_discovery() {
        let dir = temp_dir("large-body");
        let skill = dir.join(".agents/skills/big");
        fs::create_dir_all(&skill).expect("skill dir");
        fs::write(
            skill.join("SKILL.md"),
            format!(
                "---\nname: big\ndescription: Big skill\n---\n{}",
                "x".repeat(100 * 1024)
            ),
        )
        .expect("skill");
        let skills = load(&dir);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "big");
        assert_eq!(skills[0].description, "Big skill");
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn discovery_cache_refreshes_when_the_skill_changes() {
        let dir = temp_dir("cache");
        let skill = dir.join(".claude/skills/notes");
        fs::create_dir_all(&skill).expect("skill dir");
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: notes\ndescription: first\n---\n",
        )
        .expect("skill");
        assert_eq!(load(&dir)[0].description, "first");
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: notes\ndescription: second version\n---\n",
        )
        .expect("skill");
        assert_eq!(load(&dir)[0].description, "second version");
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_missing_description_falls_back_to_the_first_body_line() {
        let dir = temp_dir("fallback");
        let skill = dir.join("skills/notes");
        fs::create_dir_all(&skill).expect("skill dir");
        fs::write(skill.join("SKILL.md"), "# Heading\n\nKeep notes short.\n").expect("skill");
        let skills = load(&dir);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "notes");
        assert_eq!(skills[0].description, "Keep notes short.");
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn install_records_the_source_and_update_replaces_the_skill() {
        let dir = temp_dir("update");
        let source =
            std::env::temp_dir().join(format!("i3-skill-update-{}-source", std::process::id()));
        let _ = fs::remove_dir_all(&source);
        fs::create_dir_all(&source).expect("source");
        fs::write(
            source.join("SKILL.md"),
            "---\nname: updatable\ndescription: first\n---\nold body\n",
        )
        .expect("skill");
        fs::write(source.join("asset.txt"), "old asset\n").expect("asset");

        let name = install(&dir, &source.to_string_lossy()).expect("install");
        assert_eq!(name, "updatable");
        let recorded = source_for(&dir, "updatable").expect("source");
        assert_eq!(
            recorded,
            fs::canonicalize(&source)
                .expect("canonical source")
                .to_string_lossy()
        );

        fs::write(
            source.join("SKILL.md"),
            "---\nname: updatable\ndescription: second\n---\nnew body\n",
        )
        .expect("updated skill");
        fs::write(source.join("asset.txt"), "new asset\n").expect("updated asset");
        let updated = update(&dir, "updatable").expect("update");
        assert_eq!(updated, "updatable");
        assert_eq!(
            fs::read_to_string(dir.join("skills/updatable/SKILL.md")).expect("skill"),
            "---\nname: updatable\ndescription: second\n---\nnew body\n"
        );
        assert_eq!(
            fs::read_to_string(dir.join("skills/updatable/asset.txt")).expect("asset"),
            "new asset\n"
        );
        assert_eq!(source_for(&dir, "updatable"), Some(recorded));
        fs::remove_dir_all(&dir).ok();
        fs::remove_dir_all(&source).ok();
    }

    #[test]
    fn update_failure_keeps_the_installed_skill() {
        let dir = temp_dir("update-fail");
        let source =
            std::env::temp_dir().join(format!("i3-skill-update-{}-missing", std::process::id()));
        let _ = fs::remove_dir_all(&source);
        fs::create_dir_all(&source).expect("source");
        fs::write(
            source.join("SKILL.md"),
            "---\nname: stable\ndescription: keep me\n---\nold body\n",
        )
        .expect("skill");
        install(&dir, &source.to_string_lossy()).expect("install");
        fs::remove_dir_all(&source).expect("remove source");

        let error = update(&dir, "stable").expect_err("missing source");
        assert!(error.contains("resolve skill"), "{error}");
        assert_eq!(
            fs::read_to_string(dir.join("skills/stable/SKILL.md")).expect("old skill"),
            "---\nname: stable\ndescription: keep me\n---\nold body\n"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn parses_github_repository_tree_and_blob_urls() {
        let bare = parse_github_url("https://github.com/multica-ai/andrej-karpathy-skills")
            .expect("bare URL");
        assert_eq!(
            bare,
            GitHubSkill {
                owner: "multica-ai".to_string(),
                repo: "andrej-karpathy-skills".to_string(),
                reference: "HEAD".to_string(),
                path: Vec::new(),
            }
        );
        let tree = parse_github_url(
            "https://github.com/multica-ai/andrej-karpathy-skills/tree/main/skills/karpathy-guidelines?plain=1",
        )
        .expect("tree URL");
        assert_eq!(tree.reference, "main");
        assert_eq!(tree.path, ["skills", "karpathy-guidelines"]);
        assert_eq!(
            tree.archive_url(),
            "https://codeload.github.com/multica-ai/andrej-karpathy-skills/tar.gz/main"
        );

        let blob = parse_github_url(
            "https://github.com/multica-ai/andrej-karpathy-skills/blob/main/skills/karpathy-guidelines/SKILL.md",
        )
        .expect("blob URL");
        assert_eq!(blob.path, ["skills", "karpathy-guidelines"]);
    }

    #[test]
    fn rejects_non_github_or_unsafe_urls() {
        assert!(parse_github_url("https://example.com/skills/foo").is_err());
        assert!(parse_github_url("https://github.com/owner/repo/tree/main/../escape").is_err());
        assert!(parse_github_url("https://github.com/owner/repo/blob/main/README.md").is_err());
        assert!(parse_github_url("https://github.com/owner/repo/issues").is_err());
    }

    #[test]
    fn install_copies_a_skill_directory_and_its_assets() {
        let dir = temp_dir("install");
        let source =
            std::env::temp_dir().join(format!("i3-skill-source-{}-install", std::process::id()));
        let _ = fs::remove_dir_all(&source);
        fs::create_dir_all(source.join("assets")).expect("source");
        fs::write(
            source.join("SKILL.md"),
            "---\nname: review\ndescription: Review changes\n---\nRead the diff.\n",
        )
        .expect("skill");
        fs::write(source.join("assets/check.txt"), "asset\n").expect("asset");

        let name = install(&dir, &source.to_string_lossy()).expect("install");
        assert_eq!(name, "review");
        assert_eq!(
            fs::read_to_string(dir.join("skills/review/assets/check.txt")).expect("copied asset"),
            "asset\n"
        );
        let skills = load(&dir);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "review");
        assert_eq!(skills[0].path, dir.join("skills/review/SKILL.md"));

        let duplicate = install(&dir, &source.to_string_lossy()).expect_err("duplicate");
        assert!(duplicate.contains("already exists"), "{duplicate}");
        fs::remove_dir_all(&dir).ok();
        fs::remove_dir_all(&source).ok();
    }

    #[test]
    fn install_accepts_a_skill_md_path() {
        let dir = temp_dir("install-file");
        let source =
            std::env::temp_dir().join(format!("i3-skill-file-{}-install", std::process::id()));
        let _ = fs::remove_dir_all(&source);
        fs::create_dir_all(&source).expect("source");
        fs::write(
            source.join("SKILL.md"),
            "---\nname: file-skill\ndescription: From a file\n---\n",
        )
        .expect("skill");

        let name = install(&dir, &source.join("SKILL.md").to_string_lossy()).expect("install");
        assert_eq!(name, "file-skill");
        assert!(dir.join("skills/file-skill/SKILL.md").is_file());
        fs::remove_dir_all(&dir).ok();
        fs::remove_dir_all(&source).ok();
    }

    #[test]
    fn duplicate_names_keep_the_first_skill() {
        let dir = temp_dir("duplicate");
        for folder in ["a", "b"] {
            let skill = dir.join("skills").join(folder);
            fs::create_dir_all(&skill).expect("skill dir");
            fs::write(skill.join("SKILL.md"), "---\nname: same\n---\n").expect("skill");
        }
        let skills = load(&dir);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].path, dir.join("skills/a/SKILL.md"));
        fs::remove_dir_all(dir).ok();
    }
}
