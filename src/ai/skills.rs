//! Workspace skill discovery.
//!
//! A skill is `skills/<name>/SKILL.md` beside the workspace root. Only the
//! frontmatter name/description enters the prompt; the body stays on disk and
//! is read through `native/read_file` when the model needs it.

use std::fs;
use std::path::{Path, PathBuf};

pub const MAX_SKILL_BYTES: u64 = 64 << 10;
const MAX_SKILLS: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

pub fn load(root: &Path) -> Vec<Skill> {
    let dir = root.join("skills");
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };
    let mut skills = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    paths.sort();
    for path in paths {
        if skills.len() >= MAX_SKILLS {
            break;
        }
        let file = path.join("SKILL.md");
        if !file.is_file() {
            continue;
        }
        let Some(text) = read(&file) else {
            continue;
        };
        let fallback = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (name, description) = parse(&text, &fallback);
        if name.is_empty() || !seen.insert(name.clone()) {
            continue;
        }
        skills.push(Skill {
            name,
            description,
            path: file,
        });
    }
    skills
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

fn read(path: &Path) -> Option<String> {
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_SKILL_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    Some(text.strip_prefix('\u{feff}').unwrap_or(&text).to_string())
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
