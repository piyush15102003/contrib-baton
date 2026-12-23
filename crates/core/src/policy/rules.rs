//! `rules.toml`: loading, local override, validation (HLD §4 `rules.toml`; LLD policy §4).
//!
//! The bundled file is compiled in with `include_str!`. A local file in the config folder
//! merges over it: a local rule with the same `id` replaces the bundled one, a new `id`
//! is added, and `disable = ["id"]` removes a bundled rule. Every pattern is compiled at
//! load, so a typo is an error naming the file and line, never a silent non-match later.

use std::collections::BTreeMap;

use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use toml::Spanned;

use super::Level;

pub const BUNDLED: &str = include_str!("../../rules.toml");

#[derive(Debug, Clone)]
pub struct Rule {
    pub id: String,
    pub level: Level,
    pub priority: u32,
    pub label: String,
    pub pattern: Regex,
    /// Must also match the block (or its heading) for the rule to fire.
    pub also: Option<Regex>,
    /// `true` = only heading lines are tested (`scope = "heading"`).
    pub heading_only: bool,
}

/// A `[[claim]]` rule: a phrase that means "I am working on this issue" (HLD §4 `issues`).
#[derive(Debug, Clone)]
pub struct ClaimRule {
    pub id: String,
    pub label: String,
    pub pattern: Regex,
}

#[derive(Debug, Clone)]
pub struct Rules {
    rules: Vec<Rule>,
    claims: Vec<ClaimRule>,
    /// Changes whenever any rule text changes. Cached verdicts are keyed on it, so editing
    /// `rules.toml` re-classifies every repo instead of serving stale answers.
    fingerprint: String,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum RulesError {
    #[error("{origin}: {message}")]
    Toml { origin: String, message: String },
    #[error("{origin}:{line}: rule `{id}`: {message}")]
    Rule {
        origin: String,
        line: usize,
        id: String,
        message: String,
    },
}

#[derive(Deserialize)]
struct RawFile {
    #[serde(default)]
    vars: BTreeMap<String, String>,
    #[serde(default)]
    disable: Vec<String>,
    #[serde(default)]
    policy: Vec<RawRule>,
    #[serde(default)]
    claim: Vec<RawClaim>,
}

#[derive(Deserialize, Clone)]
struct RawClaim {
    id: Spanned<String>,
    label: String,
    pattern: Spanned<String>,
}

#[derive(Deserialize, Clone)]
struct RawRule {
    id: Spanned<String>,
    level: Level,
    priority: u32,
    label: String,
    pattern: Spanned<String>,
    also: Option<Spanned<String>>,
    #[serde(default)]
    scope: Scope,
}

#[derive(Deserialize, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Scope {
    #[default]
    Any,
    Heading,
}

impl Rules {
    pub fn bundled() -> Rules {
        Rules::load(None).expect("the bundled rules.toml is valid (a unit test checks this)")
    }

    /// The bundled rules, with `local` (origin name, file text) merged over them.
    pub fn load(local: Option<(&str, &str)>) -> Result<Rules, RulesError> {
        let base = parse(BUNDLED, "bundled rules.toml")?;
        let mut vars = base.vars.clone();
        let mut raw: Vec<(RawRule, &str, &str)> = base
            .policy
            .iter()
            .cloned()
            .map(|r| (r, "bundled rules.toml", BUNDLED))
            .collect();

        let mut raw_claims: Vec<(RawClaim, &str, &str)> = base
            .claim
            .iter()
            .cloned()
            .map(|c| (c, "bundled rules.toml", BUNDLED))
            .collect();

        // Note: the fingerprint covers the whole text, claims included, so editing a claim
        // phrase also re-classifies cached policies once. Harmless, and simpler than two keys.
        let mut fingerprint_input = BUNDLED.to_string();
        if let Some((origin, text)) = local {
            let over = parse(text, origin)?;
            vars.extend(over.vars);
            // `disable` and same-id replacement work the same for both rule kinds.
            raw.retain(|(r, _, _)| !over.disable.contains(r.id.get_ref()));
            raw_claims.retain(|(c, _, _)| !over.disable.contains(c.id.get_ref()));
            for rule in over.policy {
                raw.retain(|(r, _, _)| r.id.get_ref() != rule.id.get_ref());
                raw.push((rule, origin, text));
            }
            for claim in over.claim {
                raw_claims.retain(|(c, _, _)| c.id.get_ref() != claim.id.get_ref());
                raw_claims.push((claim, origin, text));
            }
            fingerprint_input.push('\0');
            fingerprint_input.push_str(text);
        }

        let mut rules = Vec::new();
        for (r, origin, text) in raw {
            rules.push(compile(&r, &vars, origin, text)?);
        }
        let mut claims = Vec::new();
        for (c, origin, text) in raw_claims {
            let id = c.id.get_ref().clone();
            claims.push(ClaimRule {
                pattern: build_regex(&c.pattern, &vars, origin, text, &id)?,
                id,
                label: c.label.clone(),
            });
        }
        Ok(Rules {
            rules,
            claims,
            fingerprint: fnv1a_hex(&fingerprint_input),
        })
    }

    pub fn iter(&self) -> impl Iterator<Item = &Rule> {
        self.rules.iter()
    }

    /// The `[[claim]]` phrases, bundled plus local.
    pub fn claims(&self) -> &[ClaimRule] {
        &self.claims
    }

    pub fn len(&self) -> usize {
        self.rules.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
}

fn parse(text: &str, origin: &str) -> Result<RawFile, RulesError> {
    toml::from_str(text).map_err(|e| RulesError::Toml {
        origin: origin.to_string(),
        // toml's message already carries line, column and the offending text.
        message: e.to_string(),
    })
}

fn line_of(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())].matches('\n').count() + 1
}

/// Allowed priority range per level. Ranges do not overlap, so the highest priority always
/// decides the level and a rule author cannot make `permit` outrank `ban` by accident.
fn range(level: Level) -> std::ops::RangeInclusive<u32> {
    match level {
        Level::Ban => 80..=99,
        Level::Restrict => 60..=79,
        Level::Disclose => 40..=59,
        Level::Permit => 20..=39,
        Level::Unknown => 1..=9,
    }
}

fn expand(pattern: &str, vars: &BTreeMap<String, String>) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = pattern;
    while let Some(start) = rest.find('{') {
        let after = &rest[start + 1..];
        match after.find('}') {
            // `{ai}` is a variable; `{0,60}` is a regex repetition and has digits/commas.
            Some(end)
                if !after[..end].is_empty()
                    && after[..end]
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c == '_') =>
            {
                let name = &after[..end];
                let value = vars
                    .get(name)
                    .ok_or_else(|| format!("unknown variable `{{{name}}}`"))?;
                out.push_str(&rest[..start]);
                out.push_str(value);
                rest = &after[end + 1..];
            }
            _ => {
                out.push_str(&rest[..=start]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    Ok(out)
}

fn compile(
    raw: &RawRule,
    vars: &BTreeMap<String, String>,
    origin: &str,
    text: &str,
) -> Result<Rule, RulesError> {
    let id = raw.id.get_ref().clone();
    let fail = |span_start: usize, message: String| RulesError::Rule {
        origin: origin.to_string(),
        line: line_of(text, span_start),
        id: id.clone(),
        message,
    };
    if !range(raw.level).contains(&raw.priority) {
        let r = range(raw.level);
        return Err(fail(
            raw.id.span().start,
            format!(
                "priority {} is outside {}..={} for level `{}`",
                raw.priority,
                r.start(),
                r.end(),
                raw.level.as_str()
            ),
        ));
    }
    let build = |s: &Spanned<String>| -> Result<Regex, RulesError> {
        let expanded = expand(s.get_ref(), vars).map_err(|m| fail(s.span().start, m))?;
        RegexBuilder::new(&expanded)
            .case_insensitive(true)
            .size_limit(1 << 20)
            .build()
            .map_err(|e| fail(s.span().start, format!("invalid regex: {e}")))
    };
    Ok(Rule {
        pattern: build(&raw.pattern)?,
        also: raw.also.as_ref().map(build).transpose()?,
        id,
        level: raw.level,
        priority: raw.priority,
        label: raw.label.clone(),
        heading_only: raw.scope == Scope::Heading,
    })
}

fn build_regex(
    s: &Spanned<String>,
    vars: &BTreeMap<String, String>,
    origin: &str,
    text: &str,
    id: &str,
) -> Result<Regex, RulesError> {
    let fail = |message: String| RulesError::Rule {
        origin: origin.to_string(),
        line: line_of(text, s.span().start),
        id: id.to_string(),
        message,
    };
    let expanded = expand(s.get_ref(), vars).map_err(fail)?;
    RegexBuilder::new(&expanded)
        .case_insensitive(true)
        .size_limit(1 << 20)
        .build()
        .map_err(|e| fail(format!("invalid regex: {e}")))
}

/// FNV-1a, 64 bit. `std`'s hasher is allowed to change between Rust versions; a cache key
/// stored on disk must not, so this tiny stable one is written out by hand.
pub fn fnv1a_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_claim_phrases_load_and_match_typical_claims() {
        let rules = Rules::bundled();
        assert!(rules.claims().len() >= 5);
        let hit = |s: &str| rules.claims().iter().any(|c| c.pattern.is_match(s));
        for s in [
            "Hi! I'd like to work on this.",
            "Can I take this one?",
            "I'll take this",
            "Please assign this to me",
            "/assign",
            "I am working on this",
            "May I work on this issue?",
            "/take",
        ] {
            assert!(hit(s), "should be a claim: {s}");
        }
        for s in [
            "This is a duplicate of #12.",
            "Thanks for the report, we will look into it.",
            "I can reproduce this on Linux.",
            "Who is working on the release?",
        ] {
            assert!(!hit(s), "should not be a claim: {s}");
        }
    }

    #[test]
    fn claim_rules_follow_the_same_override_rules_as_policies() {
        let local = r#"
disable = ["claim-assign-me"]

[[claim]]
id = "claim-mine"
label = "custom"
pattern = "je prends"
"#;
        let rules = Rules::load(Some(("local", local))).unwrap();
        assert!(rules.claims().iter().any(|c| c.id == "claim-mine"));
        assert!(rules.claims().iter().all(|c| c.id != "claim-assign-me"));
    }

    #[test]
    fn an_invalid_claim_pattern_names_the_line() {
        let local = "\n[[claim]]\nid = \"bad\"\nlabel = \"x\"\npattern = \"(oops\"\n";
        let err = Rules::load(Some(("rules.toml", local)))
            .unwrap_err()
            .to_string();
        assert!(err.starts_with("rules.toml:5: rule `bad`"), "{err}");
    }

    #[test]
    fn the_bundled_rules_load() {
        let rules = Rules::bundled();
        assert!(rules.len() >= 15, "{}", rules.len());
        assert!(rules.iter().any(|r| r.level == Level::Ban));
        assert!(rules.iter().any(|r| r.level == Level::Unknown));
    }

    #[test]
    fn a_local_rule_with_a_new_id_is_added() {
        let local = r#"
[[policy]]
id = "mine"
level = "ban"
priority = 95
label = "my rule"
pattern = "no robots"
"#;
        let rules = Rules::load(Some(("local rules.toml", local))).unwrap();
        assert!(rules.iter().any(|r| r.id == "mine"));
        assert_eq!(rules.len(), Rules::bundled().len() + 1);
    }

    #[test]
    fn a_local_rule_with_an_existing_id_replaces_it() {
        let local = r#"
[[policy]]
id = "permit-welcome"
level = "permit"
priority = 30
label = "replaced"
pattern = "totally different"
"#;
        let rules = Rules::load(Some(("local", local))).unwrap();
        let r = rules.iter().find(|r| r.id == "permit-welcome").unwrap();
        assert_eq!(r.label, "replaced");
        assert_eq!(rules.len(), Rules::bundled().len());
    }

    #[test]
    fn disable_removes_a_bundled_rule() {
        let rules = Rules::load(Some(("local", r#"disable = ["mention-only"]"#))).unwrap();
        assert!(rules.iter().all(|r| r.id != "mention-only"));
    }

    #[test]
    fn an_invalid_regex_names_the_file_the_line_and_the_rule() {
        let local = "\n\n[[policy]]\nid = \"broken\"\nlevel = \"ban\"\npriority = 90\nlabel = \"x\"\npattern = \"(unclosed\"\n";
        let err = Rules::load(Some(("~/rules.toml", local))).unwrap_err();
        match err {
            RulesError::Rule {
                origin,
                line,
                id,
                message,
            } => {
                assert_eq!(origin, "~/rules.toml");
                assert_eq!(line, 8, "the pattern is on line 8");
                assert_eq!(id, "broken");
                assert!(message.contains("invalid regex"), "{message}");
            }
            other => panic!("wrong error: {other:?}"),
        }
    }

    #[test]
    fn invalid_toml_is_an_error_not_a_panic() {
        let err = Rules::load(Some(("local", "[[policy"))).unwrap_err();
        assert!(matches!(err, RulesError::Toml { .. }), "{err:?}");
    }

    #[test]
    fn a_priority_outside_the_levels_range_is_rejected() {
        let local = "[[policy]]\nid = \"x\"\nlevel = \"permit\"\npriority = 95\nlabel = \"x\"\npattern = \"y\"\n";
        let err = Rules::load(Some(("local", local))).unwrap_err().to_string();
        assert!(err.contains("outside 20..=39"), "{err}");
    }

    #[test]
    fn an_unknown_variable_is_an_error() {
        let local = "[[policy]]\nid = \"x\"\nlevel = \"ban\"\npriority = 90\nlabel = \"x\"\npattern = \"{nope} here\"\n";
        let err = Rules::load(Some(("local", local))).unwrap_err().to_string();
        assert!(err.contains("unknown variable `{nope}`"), "{err}");
    }

    #[test]
    fn regex_repetition_braces_are_not_mistaken_for_variables() {
        assert_eq!(
            expand("a{0,60}b{2}", &BTreeMap::new()).unwrap(),
            "a{0,60}b{2}"
        );
    }

    #[test]
    fn editing_a_local_rule_changes_the_fingerprint() {
        let a = Rules::load(Some(("l", "disable = [\"mention-only\"]"))).unwrap();
        let b = Rules::load(Some(("l", "disable = [\"permit-welcome\"]"))).unwrap();
        assert_ne!(a.fingerprint(), b.fingerprint());
        assert_ne!(a.fingerprint(), Rules::bundled().fingerprint());
        assert_eq!(
            Rules::bundled().fingerprint(),
            Rules::bundled().fingerprint()
        );
    }
}
