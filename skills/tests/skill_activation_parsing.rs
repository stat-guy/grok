use grok_skills::{normalize_skill_name, parse_explicit_skill_invocation};

#[test]
fn exact_skill_name_match_is_required_for_activation() {
    assert_eq!(
        parse_explicit_skill_invocation("$code-review"),
        Some("code-review")
    );
    assert_eq!(normalize_skill_name("$Code-Review"), "code-review");
    assert_eq!(parse_explicit_skill_invocation("$100"), Some("100"));
}

#[test]
fn ordinary_dollar_prefixed_text_is_not_treated_as_a_skill() {
    assert_eq!(
        parse_explicit_skill_invocation("please use $code-review"),
        None
    );
    assert_eq!(parse_explicit_skill_invocation("$code review"), None);
}
