//! The kinds of Agent.

use jidoka_domain::agent::{AgentKind, default_kind};

#[test]
fn every_kind_has_a_name_that_stands_for_it() {
    for kind in AgentKind::ALL {
        assert_eq!(AgentKind::from_name(kind.name()), Some(kind));
    }
    assert_eq!(AgentKind::from_name("gemini"), None);
    assert_eq!(AgentKind::ClaudeCode.name(), "claude-code");
    assert_eq!(AgentKind::Agy.name(), "agy");
    assert_eq!(AgentKind::from_name("agy"), Some(AgentKind::Agy));
}

#[test]
fn a_role_is_run_by_claude_code_until_a_project_says_otherwise() {
    assert_eq!(default_kind("developer"), AgentKind::ClaudeCode);
}
