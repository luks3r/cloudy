//! Archive rules: per-entry policy (ADR-0009). User rules run before the
//! built-in ones; the first match wins. `skip` keeps an entry local;
//! `archive` sets its age threshold (and so can override a built-in skip).

use std::{fmt, path::Path};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// Glob on the entry name: `*`, `?`; case-insensitive.
    pub name: Option<String>,
    /// Relative path that must exist inside the entry, e.g. `.git`.
    pub contains: Option<String>,
    pub action: RuleAction,
    /// `archive` only: replaces `archive.min_age_days` for matches.
    pub min_age_days: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleAction {
    Skip,
    Archive,
}

/// Re-downloadable installers and images; also the `Installers` category.
pub const INSTALLER_EXTS: &[&str] = &[
    "dmg", "pkg", "exe", "msi", "deb", "rpm", "appimage", "iso", "apk", "ipa",
];

/// Git repos, then installers.
pub fn builtin() -> Vec<Rule> {
    let skip = |name: Option<&str>, contains: Option<&str>| Rule {
        name: name.map(String::from),
        contains: contains.map(String::from),
        action: RuleAction::Skip,
        min_age_days: None,
    };
    let mut rules = vec![skip(None, Some(".git"))];
    for ext in INSTALLER_EXTS {
        rules.push(skip(Some(&format!("*.{ext}")), None));
    }
    rules
}

/// First matching rule: `user` first, then `builtin()`.
pub fn first_match(user: &[Rule], path: &Path, name: &str) -> Option<Rule> {
    user.iter()
        .cloned()
        .chain(builtin())
        .find(|r| r.matches(path, name))
}

impl Rule {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.name.is_some() || self.contains.is_some(),
            "archive rule needs `name` or `contains`"
        );
        if let Some(c) = &self.contains {
            let p = Path::new(c);
            ensure!(
                !c.is_empty() && p.is_relative() && !c.split('/').any(|s| s == ".."),
                "archive rule `contains` must be a relative path inside the entry: {c}"
            );
        }
        ensure!(
            self.action == RuleAction::Archive || self.min_age_days.is_none(),
            "archive rule `min_age_days` needs action = \"archive\""
        );
        Ok(())
    }

    fn matches(&self, path: &Path, name: &str) -> bool {
        self.name.as_deref().is_none_or(|g| glob(g, name))
            && self
                .contains
                .as_deref()
                .is_none_or(|c| path.join(c).symlink_metadata().is_ok())
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("rule:")?;
        if let Some(n) = &self.name {
            write!(f, " name {n}")?;
        }
        if let Some(c) = &self.contains {
            write!(f, " contains {c}")?;
        }
        Ok(())
    }
}

/// Wildcard match (`*` any run, `?` one char), case-insensitive.
fn glob(pattern: &str, s: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let s: Vec<char> = s.to_lowercase().chars().collect();
    let (mut i, mut j, mut star, mut mark) = (0, 0, None, 0);
    while j < s.len() {
        if i < p.len() && (p[i] == '?' || p[i] == s[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '*' {
            star = Some(i);
            mark = j;
            i += 1;
        } else if let Some(st) = star {
            i = st + 1;
            mark += 1;
            j = mark;
        } else {
            return false;
        }
    }
    p[i..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(glob("*.dmg", "Foo.DMG"));
        assert!(glob("a?c*", "abcdef"));
        assert!(glob("*", ""));
        assert!(glob("*a*b", "xxaxxb"));
        assert!(!glob("*.dmg", "x.dmg.part"));
        assert!(!glob("a?c", "ac"));
    }

    #[test]
    fn user_rules_win_over_builtin() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        assert_eq!(
            first_match(&[], &p.join("x.dmg"), "x.dmg").map(|r| r.action),
            Some(RuleAction::Skip)
        );
        let keep = Rule {
            name: Some("*.dmg".into()),
            contains: None,
            action: RuleAction::Archive,
            min_age_days: Some(30),
        };
        let r = first_match(std::slice::from_ref(&keep), &p.join("x.dmg"), "x.dmg");
        assert_eq!(r, Some(keep));
        assert!(first_match(&[], &p.join("a.pdf"), "a.pdf").is_none());
    }

    #[test]
    fn contains_detects_git_repo() {
        let d = tempfile::tempdir().unwrap();
        let repo = d.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let r = first_match(&[], &repo, "repo").unwrap();
        assert_eq!(r.to_string(), "rule: contains .git");
        assert!(first_match(&[], d.path(), "plain").is_none());
    }

    #[test]
    fn validation() {
        let mut r = Rule {
            name: None,
            contains: None,
            action: RuleAction::Skip,
            min_age_days: None,
        };
        assert!(r.validate().is_err());
        r.contains = Some("../x".into());
        assert!(r.validate().is_err());
        r.contains = Some(".git".into());
        assert!(r.validate().is_ok());
        r.min_age_days = Some(3);
        assert!(r.validate().is_err());
    }
}
