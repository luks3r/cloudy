//! Archive rules (ADR-0011). User rules are checked first, then built-ins
//! (git repos, installers); the first matching user rule decides, except
//! that a user `archive` rule beats a matching built-in skip only with
//! `override_builtin = true`. So a broad rule such as `name = "*"` that only
//! sets an age never archives git repos or installers by accident.
//!
//! Invalid rules do not parse: a rule has a name glob, a `contains` path or
//! both, and only `archive` rules carry an age or an override.

use std::{fmt, str::FromStr, sync::LazyLock};

use serde::{Deserialize, Serialize};

use crate::{
    category::INSTALLER_EXTS,
    types::{Days, Invalid, RelPath},
};

/// Case-insensitive wildcard pattern on an entry name: `*` any run, `?` one
/// character.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Glob {
    pattern: String,
    chars: Vec<char>,
}

impl FromStr for Glob {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Invalid> {
        if s.is_empty() {
            return Err(Invalid::new("glob", s, "must not be empty"));
        }
        Ok(Self {
            pattern: s.to_owned(),
            chars: s.chars().collect(),
        })
    }
}

impl TryFrom<String> for Glob {
    type Error = Invalid;
    fn try_from(s: String) -> Result<Self, Invalid> {
        s.parse()
    }
}

impl From<Glob> for String {
    fn from(g: Glob) -> String {
        g.pattern
    }
}

impl fmt::Display for Glob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.pattern)
    }
}

impl Glob {
    /// Linear wildcard match with one backtrack point. `*` is tested before
    /// a literal match, so a `*` in the name cannot swallow the wildcard.
    /// Case is folded per character, never on the whole string: lowercasing
    /// can turn one character into several (`İ` → `i` + U+0307), and `?`
    /// must consume exactly one character of the name.
    pub fn matches(&self, name: &str) -> bool {
        let p = &self.chars;
        let s: Vec<char> = name.chars().collect();
        let (mut i, mut j) = (0, 0);
        let mut star: Option<(usize, usize)> = None;
        while j < s.len() {
            match p.get(i) {
                Some('*') => {
                    star = Some((i, j));
                    i += 1;
                }
                Some(&c) if c == '?' || s.get(j).is_some_and(|&n| same_letter(c, n)) => {
                    i += 1;
                    j += 1;
                }
                Some(_) | None => match star {
                    Some((si, sj)) => {
                        i = si + 1;
                        j = sj + 1;
                        star = Some((si, sj + 1));
                    }
                    None => return false,
                },
            }
        }
        p.iter().skip(i).all(|&c| c == '*')
    }
}

/// Case-insensitive equality of two characters.
fn same_letter(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

/// What a rule tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Matcher {
    Name(Glob),
    /// A relative path that must exist inside the entry, e.g. `.git`.
    Contains(RelPath),
    Both(Glob, RelPath),
}

/// What a matching rule does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    /// Keep the entry local.
    Skip,
    /// Archive it, optionally with its own age threshold.
    Archive {
        min_age: Option<Days>,
        /// Also archive entries a built-in rule skips.
        override_builtin: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawRule", into = "RawRule")]
pub struct Rule {
    pub matcher: Matcher,
    pub policy: Policy,
}

/// The TOML shape (`[[archive.rules]]`); `Rule` is its checked form.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<Glob>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    contains: Option<RelPath>,
    action: RawAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    min_age_days: Option<Days>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    override_builtin: bool,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawAction {
    Skip,
    Archive,
}

impl TryFrom<RawRule> for Rule {
    type Error = Invalid;
    fn try_from(r: RawRule) -> Result<Self, Invalid> {
        let matcher = match (r.name, r.contains) {
            (Some(n), Some(c)) => Matcher::Both(n, c),
            (Some(n), None) => Matcher::Name(n),
            (None, Some(c)) => Matcher::Contains(c),
            (None, None) => {
                return Err(Invalid::new(
                    "archive rule",
                    "",
                    "needs `name` or `contains`",
                ));
            }
        };
        let policy = match r.action {
            RawAction::Archive => Policy::Archive {
                min_age: r.min_age_days,
                override_builtin: r.override_builtin,
            },
            RawAction::Skip if r.min_age_days.is_some() || r.override_builtin => {
                return Err(Invalid::new(
                    "archive rule",
                    "action = \"skip\"",
                    "`min_age_days` and `override_builtin` need action = \"archive\"",
                ));
            }
            RawAction::Skip => Policy::Skip,
        };
        Ok(Self { matcher, policy })
    }
}

impl From<Rule> for RawRule {
    fn from(r: Rule) -> Self {
        let (name, contains) = match r.matcher {
            Matcher::Name(n) => (Some(n), None),
            Matcher::Contains(c) => (None, Some(c)),
            Matcher::Both(n, c) => (Some(n), Some(c)),
        };
        let (action, min_age_days, override_builtin) = match r.policy {
            Policy::Skip => (RawAction::Skip, None, false),
            Policy::Archive {
                min_age,
                override_builtin,
            } => (RawAction::Archive, min_age, override_builtin),
        };
        Self {
            name,
            contains,
            action,
            min_age_days,
            override_builtin,
        }
    }
}

impl Rule {
    fn skip(matcher: Matcher) -> Self {
        Self {
            matcher,
            policy: Policy::Skip,
        }
    }

    /// `contains` asks the caller whether a path exists inside the entry
    /// (the core does no IO; `LocalFiles::contains` answers).
    pub fn matches(&self, name: &str, contains: &mut impl FnMut(&RelPath) -> bool) -> bool {
        match &self.matcher {
            Matcher::Name(g) => g.matches(name),
            Matcher::Contains(c) => contains(c),
            Matcher::Both(g, c) => g.matches(name) && contains(c),
        }
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.matcher {
            Matcher::Name(g) => write!(f, "rule: name {g}"),
            Matcher::Contains(c) => write!(f, "rule: contains {c}"),
            Matcher::Both(g, c) => write!(f, "rule: name {g} contains {c}"),
        }
    }
}

/// Built-in skips: git repos (they live on remotes already), installers
/// (re-downloadable).
/// (These literals always parse; `builtin_rules_complete` checks it.)
pub static BUILTIN: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let git = RelPath::from_str(".git")
        .ok()
        .map(|c| Rule::skip(Matcher::Contains(c)));
    git.into_iter()
        .chain(INSTALLER_EXTS.iter().filter_map(|ext| {
            Glob::from_str(&format!("*.{ext}"))
                .ok()
                .map(|g| Rule::skip(Matcher::Name(g)))
        }))
        .collect()
});

/// Outcome of the rules for one entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Skip(String),
    Archive { min_age: Days },
}

pub fn decide(
    user: &[Rule],
    default_age: Days,
    name: &str,
    mut contains: impl FnMut(&RelPath) -> bool,
) -> Decision {
    let builtin = BUILTIN.iter().find(|r| r.matches(name, &mut contains));
    let Some(rule) = user.iter().find(|r| r.matches(name, &mut contains)) else {
        return builtin.map_or(
            Decision::Archive {
                min_age: default_age,
            },
            |b| Decision::Skip(b.to_string()),
        );
    };
    match rule.policy {
        Policy::Skip => Decision::Skip(rule.to_string()),
        Policy::Archive {
            override_builtin: false,
            ..
        } if builtin.is_some() => Decision::Skip(format!(
            "{} (built-in; add override_builtin = true to {rule} to archive)",
            builtin.map_or_else(String::new, ToString::to_string)
        )),
        Policy::Archive { min_age, .. } => Decision::Archive {
            min_age: min_age.unwrap_or(default_age),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glob(p: &str, s: &str) -> bool {
        p.parse::<Glob>().unwrap().matches(s)
    }

    fn rules(toml: &str) -> Vec<Rule> {
        #[derive(Deserialize)]
        struct T {
            rules: Vec<Rule>,
        }
        toml::from_str::<T>(toml).map(|t| t.rules).unwrap()
    }

    const NONE: fn(&RelPath) -> bool = |_| false;

    #[test]
    fn globs() {
        assert!(glob("*.dmg", "Foo.DMG"));
        assert!(glob("a?c*", "abcdef"));
        assert!(glob("*", ""));
        assert!(glob("*a*b", "xxaxxb"));
        assert!(!glob("*.dmg", "x.dmg.part"));
        assert!(!glob("a?c", "ac"));
        // A `*` in the name is still matched by the wildcard (was a bug).
        assert!(glob("*a", "*ba"));
        assert!(glob("*.txt", "a*b.txt"));
        // A literal `*` in the name never consumes the pattern's wildcard.
        assert!(glob("*.dmg", "*x.dmg"));
        // `?` takes one character even where lowercasing makes two.
        assert!(glob("?.txt", "İ.txt"));
        assert!(glob("?.txt", "A.txt"));
    }

    #[test]
    fn builtin_rules_complete() {
        assert_eq!(BUILTIN.len(), 1 + INSTALLER_EXTS.len());
    }

    #[test]
    fn user_skip_and_default() {
        let user = rules("[[rules]]\nname = \"*.torrent\"\naction = \"skip\"\n");
        assert_eq!(
            decide(&user, Days(7), "a.torrent", NONE),
            Decision::Skip("rule: name *.torrent".into())
        );
        assert_eq!(
            decide(&user, Days(7), "a.pdf", NONE),
            Decision::Archive { min_age: Days(7) }
        );
        assert_eq!(
            decide(&[], Days(7), "x.dmg", NONE),
            Decision::Skip("rule: name *.dmg".into())
        );
    }

    #[test]
    fn broad_archive_rule_keeps_builtin_skips() {
        let user = rules("[[rules]]\nname = \"*\"\naction = \"archive\"\nmin_age_days = 30\n");
        assert_eq!(
            decide(&user, Days(7), "a.pdf", NONE),
            Decision::Archive { min_age: Days(30) }
        );
        let Decision::Skip(why) = decide(&user, Days(7), "x.dmg", NONE) else {
            panic!("installer archived without override")
        };
        assert!(why.contains("override_builtin"), "{why}");
        assert!(matches!(
            decide(&user, Days(7), "repo", |c: &RelPath| c.as_str() == ".git"),
            Decision::Skip(_)
        ));
    }

    #[test]
    fn explicit_override_archives_builtin_skip() {
        let user = rules(
            "[[rules]]\nname = \"*.pkg\"\naction = \"archive\"\nmin_age_days = 30\noverride_builtin = true\n",
        );
        assert_eq!(
            decide(&user, Days(7), "a.pkg", NONE),
            Decision::Archive { min_age: Days(30) }
        );
    }

    #[test]
    fn invalid_rules_do_not_parse() {
        #[derive(Debug, Deserialize)]
        struct T {
            #[allow(dead_code)]
            rules: Vec<Rule>,
        }
        for bad in [
            "[[rules]]\naction = \"skip\"\n",
            "[[rules]]\ncontains = \"../x\"\naction = \"skip\"\n",
            "[[rules]]\nname = \"*\"\naction = \"skip\"\nmin_age_days = 3\n",
            "[[rules]]\nname = \"*\"\naction = \"skip\"\noverride_builtin = true\n",
            "[[rules]]\nname = \"*\"\naction = \"archive\"\ntypo = 1\n",
        ] {
            assert!(toml::from_str::<T>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn rules_round_trip() {
        let src = "[[rules]]\nname = \"*.pkg\"\ncontains = \"x\"\naction = \"archive\"\nmin_age_days = 30\noverride_builtin = true\n";
        let r = rules(src);
        assert_eq!(r[0].to_string(), "rule: name *.pkg contains x");
        #[derive(Serialize)]
        struct T<'a> {
            rules: &'a [Rule],
        }
        assert_eq!(rules(&toml::to_string(&T { rules: &r }).unwrap()), r);
    }
}
