//! A file as the contents operations of the Forges answer it.

use jidoka_forge::{Error, file_of, path_segments};
use serde_json::json;

#[test]
fn a_file_is_its_base64_content_with_or_without_lines() {
    // "hello world\n" in base64, once in one line and once broken by newlines as GitHub does.
    for content in ["aGVsbG8gd29ybGQK", "aGVsbG8g\nd29ybGQK\n"] {
        let answer = json!({"encoding": "base64", "content": content});
        assert_eq!(
            file_of(&answer, "f").unwrap(),
            Some("hello world\n".to_owned())
        );
    }
}

#[test]
fn a_directory_is_no_file_and_an_answer_that_is_not_a_text_file_is_bad() {
    assert_eq!(file_of(&json!([{"name": "a"}]), "d").unwrap(), None);
    for answer in [
        json!({"encoding": "base64"}),
        json!({"encoding": "none", "content": "aGk="}),
        json!({"encoding": "base64", "content": "!!not base64!!"}),
        // 0xFF is not UTF-8.
        json!({"encoding": "base64", "content": "/w=="}),
    ] {
        assert!(
            matches!(file_of(&answer, "f"), Err(Error::Bad(_))),
            "{answer}"
        );
    }
}

#[test]
fn a_path_keeps_its_slashes_and_encodes_the_rest() {
    assert_eq!(path_segments(".jidoka/roles.json"), ".jidoka/roles.json");
    assert_eq!(
        path_segments("dir with space/ü.md"),
        "dir%20with%20space/%C3%BC.md"
    );
}

#[test]
fn a_status_that_may_pass_is_the_forge_out_of_reach_and_one_that_will_not_is_an_answer() {
    use jidoka_forge::from_status;

    for status in [429, 500, 502, 503] {
        assert!(
            matches!(from_status(status, "f"), Error::Unreachable(_)),
            "{status}"
        );
    }
    assert!(matches!(from_status(401, "f"), Error::Denied(_)));
    assert!(matches!(from_status(403, "f"), Error::Denied(_)));
    assert!(matches!(from_status(404, "f"), Error::NotFound(_)));
    assert!(matches!(from_status(409, "f"), Error::Conflict(_)));
    assert!(matches!(from_status(418, "f"), Error::Bad(_)));
    assert!(matches!(
        jidoka_forge::map_merge_conflict(from_status(405, "m")),
        Error::Conflict(_)
    ));
    assert!(matches!(
        jidoka_forge::map_merge_conflict(from_status(422, "m")),
        Error::Conflict(_)
    ));
    assert!(matches!(
        jidoka_forge::map_merge_conflict(from_status(404, "m")),
        Error::NotFound(_)
    ));
    assert_eq!(jidoka_forge::strip_draft_prefix("Draft: Hi"), "Hi");
    assert_eq!(jidoka_forge::strip_draft_prefix("WIP: Hi"), "Hi");
    assert_eq!(jidoka_forge::strip_draft_prefix("Plain"), "Plain");
    assert_eq!(
        jidoka_forge::json_array(&serde_json::json!([1]), "items")
            .unwrap()
            .len(),
        1
    );
    assert!(matches!(
        jidoka_forge::json_array(&serde_json::json!({}), "items"),
        Err(Error::Bad(_))
    ));
}
