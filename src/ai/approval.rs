//! Tool approval policy: capability tiers, session modes, and grant precedence.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    Read,
    Write,
    Exec,
}

impl Tier {
    pub fn from_capability(capability: &str) -> Self {
        match capability {
            "read-only" => Self::Read,
            "write" => Self::Write,
            // Unknown tools are treated as code execution, never as reads.
            _ => Self::Exec,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Exec => "exec",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    AlwaysAsk,
    Write,
    Yolo,
}

impl Mode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "always-ask" => Some(Self::AlwaysAsk),
            "write" => Some(Self::Write),
            "yolo" => Some(Self::Yolo),
            _ => None,
        }
    }

    pub fn auto_approves(self, tier: Tier) -> bool {
        match self {
            Self::AlwaysAsk => false,
            Self::Write => matches!(tier, Tier::Read | Tier::Write),
            Self::Yolo => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Auto,
    Prompt,
}

/// Key for a session or persistent grant. The empty target covers a tool call
/// without a file/cwd argument; a concrete target covers only that exact path.
pub fn grant_key(server: &str, tool: &str, target: Option<&str>) -> String {
    format!("{server}\u{1f}{tool}\u{1f}{}", target.unwrap_or_default())
}

/// Folder grant key. The target is a directory; the resolver checks every
/// ancestor of a concrete path against these keys.
pub fn folder_grant_key(server: &str, tool: &str, dir: &str) -> String {
    format!("{server}\u{1f}{tool}\u{1f}f:{dir}")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrantView {
    pub server: String,
    pub tool: String,
    pub target: Option<String>,
    pub folder: bool,
}

impl GrantView {
    pub fn label(&self) -> String {
        match &self.target {
            Some(target) if self.folder => {
                format!("{}/{} [folder] {}", self.server, self.tool, target)
            }
            Some(target) => format!("{}/{} [file] {}", self.server, self.tool, target),
            None => format!("{}/{} [tool]", self.server, self.tool),
        }
    }
}

pub fn parse_grant(key: &str) -> Option<GrantView> {
    let mut parts = key.splitn(3, '\u{1f}');
    let server = parts.next()?.to_string();
    let tool = parts.next()?.to_string();
    let raw = parts.next().unwrap_or_default();
    let (target, folder) = match raw.strip_prefix("f:") {
        Some(dir) => (Some(dir.to_string()), true),
        None => ((!raw.is_empty()).then(|| raw.to_string()), false),
    };
    Some(GrantView {
        server,
        tool,
        target,
        folder,
    })
}

/// A restricted target always prompts; a session grant then skips prompts the
/// active mode would raise. A mode can only widen automation, never bypass a
/// restricted folder.
pub fn decide(mode: Mode, tier: Tier, granted: bool, restricted: bool) -> Decision {
    if restricted {
        return Decision::Prompt;
    }
    if granted || mode.auto_approves(tier) {
        Decision::Auto
    } else {
        Decision::Prompt
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_tiers_fail_closed_for_unknown_tools() {
        assert_eq!(Tier::from_capability("read-only"), Tier::Read);
        assert_eq!(Tier::from_capability("write"), Tier::Write);
        assert_eq!(Tier::from_capability("destructive"), Tier::Exec);
        assert_eq!(Tier::from_capability("unknown"), Tier::Exec);
        assert_eq!(Tier::from_capability(""), Tier::Exec);
    }

    #[test]
    fn modes_auto_approve_distinct_tiers() {
        assert!(!Mode::AlwaysAsk.auto_approves(Tier::Read));
        assert!(!Mode::AlwaysAsk.auto_approves(Tier::Exec));
        assert!(Mode::Write.auto_approves(Tier::Read));
        assert!(Mode::Write.auto_approves(Tier::Write));
        assert!(!Mode::Write.auto_approves(Tier::Exec));
        assert!(Mode::Yolo.auto_approves(Tier::Exec));
        assert_eq!(Mode::parse("WRITE "), Some(Mode::Write));
        assert_eq!(Mode::parse("ask"), None);
    }

    #[test]
    fn grant_keys_distinguish_tool_and_target() {
        assert_ne!(
            grant_key("native", "edit_file", Some("/a.rs")),
            grant_key("native", "edit_file", Some("/b.rs"))
        );
        assert_ne!(
            grant_key("native", "edit_file", None),
            grant_key("native", "write_file", None)
        );
        assert_eq!(
            grant_key("native", "read_file", None),
            "native\u{1f}read_file\u{1f}"
        );
    }

    #[test]
    fn folder_grants_parse_and_differ_from_file_grants() {
        let folder = folder_grant_key("native", "edit_file", "/work/src");
        assert_ne!(folder, grant_key("native", "edit_file", Some("/work/src")));
        let parsed = parse_grant(&folder).expect("view");
        assert_eq!(parsed.server, "native");
        assert_eq!(parsed.tool, "edit_file");
        assert_eq!(parsed.target.as_deref(), Some("/work/src"));
        assert!(parsed.folder);
        assert_eq!(parsed.label(), "native/edit_file [folder] /work/src");
        let file =
            parse_grant(&grant_key("native", "read_file", Some("/work/a.rs"))).expect("file view");
        assert!(!file.folder);
        assert_eq!(file.target.as_deref(), Some("/work/a.rs"));
    }

    #[test]
    fn restricted_folders_and_grants_override_the_mode() {
        assert_eq!(
            decide(Mode::Yolo, Tier::Read, false, true),
            Decision::Prompt
        );
        assert_eq!(
            decide(Mode::AlwaysAsk, Tier::Read, true, false),
            Decision::Auto
        );
        assert_eq!(
            decide(Mode::AlwaysAsk, Tier::Read, true, true),
            Decision::Prompt
        );
        assert_eq!(
            decide(Mode::Write, Tier::Exec, false, false),
            Decision::Prompt
        );
        assert_eq!(decide(Mode::Yolo, Tier::Exec, false, false), Decision::Auto);
    }
}
