use grok_tui::{SessionInput, TuiCommand, default_command_hints, parse_session_input};
use uuid::Uuid;

#[test]
fn command_hints_advertise_plan_and_skill_entrypoints() {
    let hints = default_command_hints();
    assert!(hints.contains(&"/plan".to_string()));
    assert!(hints.contains(&"/chat".to_string()));
    assert!(hints.contains(&"$skillname".to_string()));
}

#[test]
fn exact_skill_activation_preserves_optional_remainder() {
    let parsed = parse_session_input(
        "$repo-review inspect the src tree",
        &[String::from("repo-review")],
    );
    assert_eq!(
        parsed,
        SessionInput::ActivateSkill {
            skill_name: "repo-review".to_string(),
            remainder: Some("inspect the src tree".to_string()),
        }
    );

    let parsed = parse_session_input("$repo-review", &[String::from("repo-review")]);
    assert_eq!(
        parsed,
        SessionInput::ActivateSkill {
            skill_name: "repo-review".to_string(),
            remainder: None,
        }
    );
}

#[test]
fn ordinary_dollar_prefixed_text_stays_plain_message() {
    assert_eq!(
        parse_session_input("please use $repo-review", &[String::from("repo-review")]),
        SessionInput::Message("please use $repo-review".to_string())
    );
    assert_eq!(
        parse_session_input("$100 budget estimate", &[String::from("repo-review")]),
        SessionInput::Message("$100 budget estimate".to_string())
    );
}

#[test]
fn slash_commands_parse_into_expected_session_controls() {
    let session_id = Uuid::nil();
    assert_eq!(
        parse_session_input("/plan", &[]),
        SessionInput::Command(TuiCommand::EnterPlanMode)
    );
    assert_eq!(
        parse_session_input("/chat", &[]),
        SessionInput::Command(TuiCommand::ExitPlanMode)
    );
    assert_eq!(
        parse_session_input(&format!("/resume {session_id}"), &[]),
        SessionInput::Command(TuiCommand::Resume(Some(session_id)))
    );
    assert_eq!(
        parse_session_input(&format!("/fork {session_id}"), &[]),
        SessionInput::Command(TuiCommand::Fork(Some(session_id)))
    );
}
