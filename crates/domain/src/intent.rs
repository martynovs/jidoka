//! Non-repeatable Forge write Intents with visible ids ([ADR 0015](../../../docs/adr/0015-forge-writes-that-cannot-repeat-are-recorded-and-reconciled-before-they-are-sent.md))
//! and Forge comment neutralisation ([ADR 0016](../../../docs/adr/0016-the-factory-is-the-only-writer-to-a-forges-api.md)).

use std::fmt;

/// Prefix of every visible Intent id (`ji:XXXXXX`).
pub const VISIBLE_PREFIX: &str = "ji:";

/// Short, visible identifier of an Intent (`ji:XXXXXX`, six uppercase hex digits), shown in plain sight in text written to a Forge.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VisibleId(String);

impl VisibleId {
    /// Construct a deterministic visible id from a 24-bit value (`value & 0x00FF_FFFF`), formatted as `ji:XXXXXX`.
    #[must_use]
    pub fn from_u32(value: u32) -> Self {
        Self(format!("{VISIBLE_PREFIX}{:06X}", value & 0x00FF_FFFF))
    }

    /// Parse a visible id (`ji:` followed by six ASCII hex digits), normalizing to uppercase hex.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let hex = raw.trim().strip_prefix(VISIBLE_PREFIX)?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        Some(Self(format!(
            "{VISIBLE_PREFIX}{}",
            hex.to_ascii_uppercase()
        )))
    }

    /// The visible id as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for VisibleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Kind of non-repeatable Forge write recorded as an Intent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntentKind {
    /// Creating a new Forge issue.
    CreateIssue,
    /// Posting a new comment on a Forge issue or merge request.
    Comment,
    /// Opening a merge request for a branch.
    OpenMergeRequest,
    /// Merging a merge request at an expected head SHA.
    Merge,
}

impl IntentKind {
    /// Wire/storage name of this Intent kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CreateIssue => "create_issue",
            Self::Comment => "comment",
            Self::OpenMergeRequest => "open_merge_request",
            Self::Merge => "merge",
        }
    }

    /// Parse an Intent kind from its storage name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "create_issue" => Some(Self::CreateIssue),
            "comment" => Some(Self::Comment),
            "open_merge_request" => Some(Self::OpenMergeRequest),
            "merge" => Some(Self::Merge),
            _ => None,
        }
    }
}

/// Append `visible_id` in plain sight at the end of `body` if it is not already present.
#[must_use]
pub fn format_with_visible_id(body: &str, visible_id: &VisibleId) -> String {
    if contains_visible_id(body, visible_id) {
        return body.to_owned();
    }
    let trimmed = body.trim_end();
    if trimmed.is_empty() {
        visible_id.0.clone()
    } else {
        format!("{trimmed}\n\n{visible_id}")
    }
}

/// Whether `text` contains `visible_id` as a standalone token (not as a prefix of a longer alphanumeric token).
#[must_use]
pub fn contains_visible_id(text: &str, visible_id: &VisibleId) -> bool {
    let needle = visible_id.as_str();
    let bytes = text.as_bytes();
    let mut start = 0;
    while let Some(offset) = text.get(start..).and_then(|slice| slice.find(needle)) {
        let pos = start + offset;
        let before_ok = pos == 0
            || bytes
                .get(pos - 1)
                .is_none_or(|b| !b.is_ascii_alphanumeric() && *b != b'_');
        let end = pos + needle.len();
        let after_ok = bytes
            .get(end)
            .is_none_or(|b| !b.is_ascii_alphanumeric() && *b != b'_');
        if before_ok && after_ok {
            return true;
        }
        start = pos + 1;
    }
    false
}

const CLOSING_KEYWORDS: &[&str] = &[
    "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved",
];

/// Neutralise Forge quick actions (lines starting with `/`, such as GitLab's `/merge` or `/close`) and issue-closing keywords
/// (`closes #123`, `fixes #123`, `resolves #123`) in Agent-authored text before the Factory posts it under the Project's token (ADR 0016).
#[must_use]
pub fn neutralise_comment(text: &str) -> String {
    text.lines()
        .map(neutralise_line)
        .collect::<Vec<_>>()
        .join("\n")
}

fn neutralise_line(line: &str) -> String {
    let trimmed_start = line.trim_start();
    if trimmed_start.starts_with('/') {
        return format!("`{line}`");
    }
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while !rest.is_empty() {
        let ws_len = rest.bytes().take_while(u8::is_ascii_whitespace).count();
        if ws_len > 0 {
            if let Some(ws) = rest.get(..ws_len) {
                out.push_str(ws);
            }
            rest = rest.get(ws_len..).unwrap_or_default();
            continue;
        }
        let word_len = rest
            .bytes()
            .take_while(|b| !b.is_ascii_whitespace())
            .count();
        let word = rest.get(..word_len).unwrap_or_default();
        let after = rest.get(word_len..).unwrap_or_default();
        let lower = word.trim_end_matches(':').to_ascii_lowercase();
        let next_token = after.split_whitespace().next().unwrap_or_default();
        let refs_issue = next_token.contains('#')
            || next_token.starts_with("GH-")
            || next_token.starts_with("gh-");
        if CLOSING_KEYWORDS.contains(&lower.as_str()) && refs_issue {
            out.push('`');
            out.push_str(word);
            out.push('`');
        } else {
            out.push_str(word);
        }
        rest = after;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_id_formats_parses_and_matches_standalone() {
        let id = VisibleId::from_u32(0x00D3_4F2C);
        assert_eq!(id.as_str(), "ji:D34F2C");
        assert_eq!(id.to_string(), "ji:D34F2C");
        assert_eq!(VisibleId::parse("ji:d34f2c"), Some(id.clone()));
        assert_eq!(VisibleId::parse("ji:12345"), None);
        assert_eq!(VisibleId::parse("ji:ZZZZZZ"), None);
        assert_eq!(VisibleId::parse("D34F2C"), None);

        let body = format_with_visible_id("Ready for review.", &id);
        assert_eq!(body, "Ready for review.\n\nji:D34F2C");
        assert_eq!(format_with_visible_id(&body, &id), body);
        assert_eq!(format_with_visible_id("   ", &id), "ji:D34F2C");
        assert!(contains_visible_id(&body, &id));
        assert!(!contains_visible_id("ji:D34F2C9", &id));
        assert!(!contains_visible_id("xji:D34F2C", &id));
    }

    #[test]
    fn intent_kind_round_trips() {
        for kind in [
            IntentKind::CreateIssue,
            IntentKind::Comment,
            IntentKind::OpenMergeRequest,
            IntentKind::Merge,
        ] {
            assert_eq!(IntentKind::from_name(kind.as_str()), Some(kind));
        }
        assert_eq!(IntentKind::from_name("unknown"), None);
    }

    #[test]
    fn neutralises_quick_actions_and_closing_keywords() {
        let raw = "Looks good.\n/merge\n  /close\nFixes #42, resolves acme/widgets#9, closes GH-7 and closes: #7, not fix bug";
        let safe = neutralise_comment(raw);
        assert_eq!(
            safe,
            "Looks good.\n`/merge`\n`  /close`\n`Fixes` #42, `resolves` acme/widgets#9, `closes` GH-7 and `closes:` #7, not fix bug"
        );
    }
}
