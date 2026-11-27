use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::regex_util::CompiledRegex;
use crate::utf16::js_trim;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WidthConvertMode {
    #[default]
    Off,
    FullToHalf,
    HalfToFull,
}

impl WidthConvertMode {
    pub fn parse_str(s: Option<&str>) -> Self {
        match s.map(str::trim) {
            Some("full-to-half") => Self::FullToHalf,
            Some("half-to-full") => Self::HalfToFull,
            _ => Self::Off,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceRuleInput {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
    pub pattern: String,
    #[serde(default)]
    pub replacement: String,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub scope_title: bool,
    #[serde(default = "default_true")]
    pub scope_content: bool,
    #[serde(default)]
    pub exclude_scope: Option<String>,
    #[serde(default = "default_true")]
    pub is_enabled: bool,
    #[serde(default = "default_true")]
    pub is_regex: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceApplyOutput {
    pub text: String,
    pub has_js_replace_rules: bool,
    pub skipped_js_rule_ids: Vec<i64>,
}

fn scope_contains_book(scope_text: &str, name: &str, origin: &str) -> bool {
    (!name.is_empty() && scope_text.contains(name))
        || (!origin.is_empty() && scope_text.contains(origin))
}

pub fn scope_matches(scope: Option<&str>, name: &str, origin: &str) -> bool {
    let Some(s) = scope else {
        return true;
    };
    if js_trim(s).is_empty() {
        return true;
    }
    scope_contains_book(s, name, origin)
}

pub fn exclude_matches(exclude_scope: Option<&str>, name: &str, origin: &str) -> bool {
    let Some(s) = exclude_scope else {
        return false;
    };
    if js_trim(s).is_empty() {
        return false;
    }
    scope_contains_book(s, name, origin)
}

/// Returns true if a regex rule's replacement uses Legado `@js:` scripting.
pub fn is_js_replacement(rule: &ReplaceRuleInput) -> bool {
    if !rule.is_regex {
        return false;
    }
    let bytes = rule.replacement.as_bytes();
    bytes.len() >= 4 && bytes[..4].eq_ignore_ascii_case(b"@js:")
}

pub fn is_replace_rule_valid(rule: &ReplaceRuleInput) -> bool {
    let pat = js_trim(&rule.pattern);
    if pat.is_empty() {
        return false;
    }
    if !rule.is_regex {
        return true;
    }
    if pat.ends_with('|') && !pat.ends_with("\\|") {
        return false;
    }
    CompiledRegex::compile(&rule.pattern, false).is_ok()
}

pub fn filter_enabled_rules<'a>(
    rules: &'a [ReplaceRuleInput],
    book_name: &str,
    book_origin: &str,
    for_title: bool,
) -> Vec<&'a ReplaceRuleInput> {
    rules
        .iter()
        .filter(|rule| {
            if !rule.is_enabled {
                return false;
            }
            if for_title && !rule.scope_title {
                return false;
            }
            if !for_title && !rule.scope_content {
                return false;
            }
            if !scope_matches(rule.scope.as_deref(), book_name, book_origin) {
                return false;
            }
            if exclude_matches(rule.exclude_scope.as_deref(), book_name, book_origin) {
                return false;
            }
            true
        })
        .collect()
}

fn apply_one_rule(text: String, rule: &ReplaceRuleInput, skipped_js: &mut Vec<i64>) -> String {
    if rule.pattern.is_empty() {
        return text;
    }
    if !is_replace_rule_valid(rule) {
        return text;
    }
    if rule.is_regex {
        if is_js_replacement(rule) {
            if !skipped_js.contains(&rule.id) {
                skipped_js.push(rule.id);
            }
            return text;
        }
        let Ok(re) = CompiledRegex::compile(&rule.pattern, false) else {
            return text;
        };
        return re.replace_all_js(&text, &rule.replacement);
    }
    // Literal string replacement (matches TS `text.split(rule.pattern).join(replacement)`)
    if !text.contains(&rule.pattern) {
        return text;
    }
    text.replace(&rule.pattern, &rule.replacement)
}

/// Apply all given rules sequentially; `@js:` regex rules are skipped and recorded.
pub fn apply_rules_to_text(
    text: &str,
    rules: &[&ReplaceRuleInput],
    skipped_js: &mut Vec<i64>,
) -> String {
    let mut out = text.to_string();
    for rule in rules {
        out = apply_one_rule(out, rule, skipped_js);
    }
    out
}

/// Standalone helper for applying replace rules with scope filtering.
pub fn apply_replace_rules_standalone(
    text: &str,
    rules: &[ReplaceRuleInput],
    book_name: &str,
    book_origin: &str,
) -> ReplaceApplyOutput {
    let active = filter_enabled_rules(rules, book_name, book_origin, false);
    let mut skipped_js = Vec::new();
    let out = apply_rules_to_text(text, &active, &mut skipped_js);
    ReplaceApplyOutput {
        text: out,
        has_js_replace_rules: !skipped_js.is_empty(),
        skipped_js_rule_ids: skipped_js,
    }
}

/// Port of `applyReplaceRulesToDisplayText` in `src/shared/bookSource/replaceRuleApply.ts`.
/// `title_display_lines` contains 1-based display line numbers.
pub fn apply_replace_rules_to_display_text(
    text: &str,
    rules: &[ReplaceRuleInput],
    book_name: &str,
    book_origin: &str,
    title_display_lines: &HashSet<u32>,
) -> ReplaceApplyOutput {
    let content_rules = filter_enabled_rules(rules, book_name, book_origin, false);
    let title_rules = filter_enabled_rules(rules, book_name, book_origin, true);
    if content_rules.is_empty() && title_rules.is_empty() {
        return ReplaceApplyOutput {
            text: text.to_string(),
            has_js_replace_rules: false,
            skipped_js_rule_ids: Vec::new(),
        };
    }

    let mut skipped_js = Vec::new();
    let lines_before: Vec<&str> = if text.is_empty() {
        Vec::new()
    } else {
        text.split('\n').collect()
    };

    if content_rules.is_empty() {
        if title_rules.is_empty() || title_display_lines.is_empty() {
            // Still detect any @js: title rules if present
            for r in &title_rules {
                if is_js_replacement(r) && !skipped_js.contains(&r.id) {
                    skipped_js.push(r.id);
                }
            }
            return ReplaceApplyOutput {
                text: text.to_string(),
                has_js_replace_rules: !skipped_js.is_empty(),
                skipped_js_rule_ids: skipped_js,
            };
        }
        let mut owned: Vec<String> = lines_before.iter().map(|s| (*s).to_string()).collect();
        for &line_no in title_display_lines {
            let idx = line_no.saturating_sub(1) as usize;
            if idx < owned.len() {
                let clean = owned[idx].replace(['\r', '\n'], "");
                owned[idx] = apply_rules_to_text(&clean, &title_rules, &mut skipped_js);
            }
        }
        return ReplaceApplyOutput {
            text: owned.join("\n"),
            has_js_replace_rules: !skipped_js.is_empty(),
            skipped_js_rule_ids: skipped_js,
        };
    }

    let after_content = apply_rules_to_text(text, &content_rules, &mut skipped_js);
    if title_display_lines.is_empty() && title_rules.is_empty() {
        return ReplaceApplyOutput {
            text: after_content,
            has_js_replace_rules: !skipped_js.is_empty(),
            skipped_js_rule_ids: skipped_js,
        };
    }

    let mut lines_after: Vec<String> = if after_content.is_empty() {
        Vec::new()
    } else {
        after_content.split('\n').map(str::to_string).collect()
    };
    let same_line_count = lines_after.len() == lines_before.len();

    for &line_no in title_display_lines {
        let idx = line_no.saturating_sub(1) as usize;
        if idx >= lines_after.len() {
            continue;
        }
        let mut title_line = if same_line_count {
            lines_before
                .get(idx)
                .map(|s| (*s).to_string())
                .unwrap_or_else(|| lines_after[idx].clone())
        } else {
            lines_after[idx].clone()
        };
        if !title_rules.is_empty() {
            let clean = title_line.replace(['\r', '\n'], "");
            title_line = apply_rules_to_text(&clean, &title_rules, &mut skipped_js);
        }
        lines_after[idx] = title_line;
    }

    ReplaceApplyOutput {
        text: lines_after.join("\n"),
        has_js_replace_rules: !skipped_js.is_empty(),
        skipped_js_rule_ids: skipped_js,
    }
}

/// Port of `convertLettersWidth` + `convertDigitsWidth` in `src/shared/textWidthConvert.ts`.
pub fn apply_width_conversions(
    text: &str,
    letter_mode: WidthConvertMode,
    digit_mode: WidthConvertMode,
) -> String {
    if letter_mode == WidthConvertMode::Off && digit_mode == WidthConvertMode::Off {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let code = ch as u32;
        let mapped = match letter_mode {
            WidthConvertMode::FullToHalf
                if (0xFF21..=0xFF3A).contains(&code) || (0xFF41..=0xFF5A).contains(&code) =>
            {
                char::from_u32(code - 0xFEE0).unwrap_or(ch)
            }
            WidthConvertMode::HalfToFull
                if (0x41..=0x5A).contains(&code) || (0x61..=0x7A).contains(&code) =>
            {
                char::from_u32(code + 0xFEE0).unwrap_or(ch)
            }
            _ => match digit_mode {
                WidthConvertMode::FullToHalf if (0xFF10..=0xFF19).contains(&code) => {
                    char::from_u32(code - 0xFEE0).unwrap_or(ch)
                }
                WidthConvertMode::HalfToFull if (0x30..=0x39).contains(&code) => {
                    char::from_u32(code + 0xFEE0).unwrap_or(ch)
                }
                _ => ch,
            },
        };
        out.push(mapped);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_regex_and_js_flagging() {
        let rules = vec![
            ReplaceRuleInput {
                id: 1,
                name: "ad".into(),
                pattern: "广告".into(),
                replacement: "".into(),
                scope: None,
                scope_title: false,
                scope_content: true,
                exclude_scope: None,
                is_enabled: true,
                is_regex: false,
            },
            ReplaceRuleInput {
                id: 2,
                name: "regex".into(),
                pattern: r"\[(\d+)\]".into(),
                replacement: "($1)".into(),
                scope: None,
                scope_title: false,
                scope_content: true,
                exclude_scope: None,
                is_enabled: true,
                is_regex: true,
            },
            ReplaceRuleInput {
                id: 3,
                name: "js-rule".into(),
                pattern: "abc".into(),
                replacement: "@js:result.toUpperCase()".into(),
                scope: None,
                scope_title: false,
                scope_content: true,
                exclude_scope: None,
                is_enabled: true,
                is_regex: true,
            },
        ];
        let title_lines = HashSet::from([1u32]);
        let res = apply_replace_rules_to_display_text(
            "第一章 广告[1]\n正文广告[2]abc",
            &rules,
            "完美世界",
            "",
            &title_lines,
        );
        // Title line restored untouched (only content rules existed)
        assert_eq!(res.text, "第一章 广告[1]\n正文(2)abc");
        assert!(res.has_js_replace_rules);
        assert_eq!(res.skipped_js_rule_ids, vec![3]);
    }

    #[test]
    fn width_conversion_roundtrips() {
        let full = apply_width_conversions(
            "Ab09",
            WidthConvertMode::HalfToFull,
            WidthConvertMode::HalfToFull,
        );
        assert_eq!(full, "Ａｂ０９");
        let half = apply_width_conversions(
            &full,
            WidthConvertMode::FullToHalf,
            WidthConvertMode::FullToHalf,
        );
        assert_eq!(half, "Ab09");
    }
}
