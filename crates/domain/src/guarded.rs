//! Guarded path matching for merge Steps ([work](../../../mdbook/work/issues.md#guarded-paths)).
//!
//! Changes touching Guarded paths (CI configuration, `.wrq.toml`, `.jidoka/`, mise tool configs,
//! and any Project-configured extra paths read from the default branch) require a head-bound
//! human Inbox Handoff approval before merge.

/// Built-in Guarded path globs active for every Project.
pub const DEFAULT_GUARDED_PATTERNS: &[&str] = &[
    ".github/workflows/**",
    ".github/actions/**",
    ".gitlab-ci.yml",
    ".forgejo/workflows/**",
    ".gitea/workflows/**",
    "**/.wrq.toml",
    ".jidoka/**",
    "**/mise.toml",
    "**/.mise.toml",
    "**/mise.*.toml",
    "**/.mise.*.toml",
    "**/.tool-versions",
];

fn normalize_path(raw: &str) -> String {
    raw.replace('\\', "/")
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect::<Vec<_>>()
        .join("/")
}

/// Return sorted unique normalized paths from `changed_files` that match any built-in or extra Guarded pattern.
#[must_use]
pub fn matched_guarded_paths(changed_files: &[String], extra_patterns: &[String]) -> Vec<String> {
    let mut matched = Vec::new();
    for file in changed_files {
        let normalized = normalize_path(file);
        if normalized.is_empty() {
            continue;
        }
        let hit = DEFAULT_GUARDED_PATTERNS
            .iter()
            .any(|p| matches_glob(p, &normalized))
            || extra_patterns.iter().any(|p| matches_glob(p, &normalized));
        if hit && !matched.iter().any(|m: &String| m == &normalized) {
            matched.push(normalized);
        }
    }
    matched.sort();
    matched
}

/// Match a relative path against a glob pattern supporting `**`, `*`, and `?`.
/// Normalizes backslashes and leading `./` or `/` segments on both pattern and path,
/// and runs in polynomial time without exponential backtracking.
#[must_use]
pub fn matches_glob(pattern: &str, path: &str) -> bool {
    let norm_pat = normalize_path(pattern);
    let norm_path = normalize_path(path);
    let pat: Vec<&str> = norm_pat.split('/').filter(|s| !s.is_empty()).collect();
    let seg: Vec<&str> = norm_path.split('/').filter(|s| !s.is_empty()).collect();
    match_segments(&pat, &seg)
}

fn match_segments(pat: &[&str], seg: &[&str]) -> bool {
    let (mut pat_idx, mut seg_idx) = (0usize, 0usize);
    let mut star_pat: Option<usize> = None;
    let mut star_seg = 0usize;
    while seg_idx < seg.len() {
        if pat.get(pat_idx) == Some(&"**") {
            star_pat = Some(pat_idx);
            star_seg = seg_idx;
            pat_idx += 1;
        } else if let (Some(&p), Some(&s)) = (pat.get(pat_idx), seg.get(seg_idx))
            && match_segment(p, s)
        {
            pat_idx += 1;
            seg_idx += 1;
        } else if let Some(sp) = star_pat {
            pat_idx = sp + 1;
            star_seg += 1;
            seg_idx = star_seg;
        } else {
            return false;
        }
    }
    while pat.get(pat_idx) == Some(&"**") {
        pat_idx += 1;
    }
    pat_idx == pat.len()
}

fn match_segment(pat: &str, text: &str) -> bool {
    let pat_chars: Vec<char> = pat.chars().collect();
    let txt_chars: Vec<char> = text.chars().collect();
    let (mut pat_idx, mut txt_idx) = (0usize, 0usize);
    let mut star_pat: Option<usize> = None;
    let mut star_txt = 0usize;
    while let Some(&tc) = txt_chars.get(txt_idx) {
        if let Some(&pc) = pat_chars.get(pat_idx)
            && (pc == '?' || pc == tc)
        {
            pat_idx += 1;
            txt_idx += 1;
        } else if pat_chars.get(pat_idx) == Some(&'*') {
            star_pat = Some(pat_idx);
            star_txt = txt_idx;
            pat_idx += 1;
        } else if let Some(sp) = star_pat {
            pat_idx = sp + 1;
            star_txt += 1;
            txt_idx = star_txt;
        } else {
            return false;
        }
    }
    while pat_chars.get(pat_idx) == Some(&'*') {
        pat_idx += 1;
    }
    pat_idx == pat_chars.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_default_and_extra_guarded_paths() {
        let changed = vec![
            "src/main.rs".to_owned(),
            ".github/workflows/ci.yml".to_owned(),
            "specs/model/.wrq.toml".to_owned(),
            "/./.wrq.toml".to_owned(),
            ".jidoka\\roles.toml".to_owned(),
            "sub/mise.local.toml".to_owned(),
            ".tool-versions".to_owned(),
            "infra/prod/main.tf".to_owned(),
        ];
        let extra = vec!["./infra/prod/**".to_owned()];
        let hits = matched_guarded_paths(&changed, &extra);
        assert_eq!(
            hits,
            vec![
                ".github/workflows/ci.yml",
                ".jidoka/roles.toml",
                ".tool-versions",
                ".wrq.toml",
                "infra/prod/main.tf",
                "specs/model/.wrq.toml",
                "sub/mise.local.toml",
            ]
        );
        assert!(matches_glob("a/?/c.rs", "a/b/c.rs"));
        assert!(!matches_glob("a/?/c.rs", "a/bc/c.rs"));
        // Multi-globstar pattern finishes linearly without exponential backtracking.
        assert!(!matches_glob(
            "**/**/**/**/**/nope.rs",
            "a/b/c/d/e/f/g/h/i/j/k/l/m/n/o/p/q/r/s/t/u/v/w/x/y/z"
        ));
    }
}
