use super::*;
use crate::config::ApprovalMode;

fn no_dual() -> Vec<String> {
    Vec::new()
}

fn named() -> Vec<std::path::PathBuf> {
    vec![std::path::PathBuf::from("/tmp/example.txt")]
}

#[test]
fn write_mode_asks_before_a_file_mutation() {
    let dual = no_dual();

    for effects in [
        ToolEffects::write(),
        ToolEffects::append(),
        ToolEffects::write().union(ToolEffects::append()),
    ] {
        let evaluation = evaluate(ApprovalCall {
            tool: "write",
            effects,
            mode: ApprovalMode::Write,
            dual_confirm: &dual,
            danger: None,
            bash_pattern: None,
            paths: &named(),
            restricted: None,
        });
        assert!(
            matches!(evaluation, ApprovalEvaluation::RequiresApproval { .. }),
            "write mode asks before a call that mutates a file, got {evaluation:?}"
        );
        assert!(
            !matches!(
                evaluation,
                ApprovalEvaluation::RequiresApproval {
                    is_dual_confirm: true,
                    ..
                }
            ),
            "an ordinary write-mode refusal is not a dual-confirm refusal"
        );
    }

    for (tool, effects) in [
        ("bash", ToolEffects::write().union(ToolEffects::process())),
        ("bash", ToolEffects::process()),
        ("webfetch_write", ToolEffects::write().union(ToolEffects::network())),
    ] {
        let evaluation = evaluate(ApprovalCall {
            tool,
            effects,
            mode: ApprovalMode::Write,
            dual_confirm: &dual,
            danger: None,
            bash_pattern: None,
            paths: &named(),
            restricted: None,
        });
        assert!(
            matches!(evaluation, ApprovalEvaluation::RequiresApproval { .. }),
            "{tool} with {effects:?} must ask in write mode, got {evaluation:?}"
        );
    }
}

#[test]
fn a_restricted_path_asks_in_every_mode() {
    for mode in [
        ApprovalMode::Yolo,
        ApprovalMode::Off,
        ApprovalMode::Write,
        ApprovalMode::All,
    ] {
        let evaluation = evaluate(ApprovalCall {
            tool: "write",
            effects: ToolEffects::write(),
            mode,
            dual_confirm: &no_dual(),
            danger: None,
            bash_pattern: None,
            paths: &named(),
            restricted: Some("secrets.env"),
        });
        assert_eq!(
            evaluation,
            ApprovalEvaluation::RequiresApproval {
                reason: "path matches restricted_paths 'secrets.env'".to_string(),
                is_dual_confirm: false,
            },
            "{mode:?} must ask for a restricted path"
        );
    }
}

#[test]
fn dual_confirm_wins_over_every_mode() {
    let dual = vec![DESTRUCTIVE_SHELL.to_string()];

    for mode in [
        ApprovalMode::Yolo,
        ApprovalMode::Off,
        ApprovalMode::Write,
        ApprovalMode::All,
    ] {
        let evaluation = evaluate(ApprovalCall {
            tool: "bash",
            effects: ToolEffects::read(),
            mode,
            dual_confirm: &dual,
            danger: Some(DESTRUCTIVE_SHELL),
            bash_pattern: None,
            paths: &[],
            restricted: None,
        });
        assert_eq!(
            evaluation,
            ApprovalEvaluation::RequiresApproval {
                reason: "destructive-shell is a dual-confirm class".to_string(),
                is_dual_confirm: true,
            },
            "{mode:?} must ask when the class is listed for dual confirmation"
        );
    }

    let unrelated = evaluate(ApprovalCall {
        tool: "bash",
        effects: ToolEffects::process(),
        mode: ApprovalMode::Off,
        dual_confirm: &dual,
        danger: Some("noisy-shell"),
        bash_pattern: None,
        paths: &[],
        restricted: None,
    });
    assert!(
        unrelated.is_auto_approved(),
        "a class that is not listed must not trigger dual confirmation: {unrelated:?}"
    );
}

#[test]
fn danger_class_reuses_the_command_risk_verdict() {
    let catastrophic = serde_json::json!({ "command": "rm -rf /" });
    assert_eq!(
        danger_class("bash", &catastrophic, None),
        Some(DESTRUCTIVE_SHELL),
        "a command the classifier refuses must name a class"
    );

    let harmless = serde_json::json!({ "command": "ls" });
    assert_eq!(danger_class("bash", &harmless, None), None);

    let write = serde_json::json!({ "path": "a.txt", "content": "x" });
    assert_eq!(
        danger_class("write", &write, None),
        None,
        "only a shell command names a risk class"
    );
}

fn pattern_rule(pattern: &str, approval: BashPatternApproval) -> BashPatternRule {
    BashPatternRule {
        pattern: pattern.to_string(),
        approval,
    }
}

#[test]
fn bash_pattern_allow_rejects_commands_that_can_start_new_syntax() {
    let rules = [pattern_rule("git status*", BashPatternApproval::Allow)];
    assert!(match_bash_pattern("git status --short", &rules).is_some());
    for command in [
        "git status && rm -rf build",
        "git status; ls",
        "git status | cat",
        "git status > out.txt",
        "git status $(whoami)",
        "git status `whoami`",
        "git status\nls",
        "git status \\",
    ] {
        assert!(
            match_bash_pattern(command, &rules).is_none(),
            "allow must not cover a command carrying shell syntax: {command:?}"
        );
    }
}

#[test]
fn a_bash_pattern_cannot_override_dual_confirm() {
    let dual = vec![DESTRUCTIVE_SHELL.to_string()];
    let verdict = BashPatternVerdict {
        pattern: "rm *".to_string(),
        approval: BashPatternApproval::Allow,
    };
    let evaluation = evaluate(ApprovalCall {
        tool: "bash",
        effects: ToolEffects::process(),
        mode: ApprovalMode::All,
        dual_confirm: &dual,
        danger: Some(DESTRUCTIVE_SHELL),
        bash_pattern: Some(&verdict),
        paths: &[],
        restricted: None,
    });
    assert_eq!(
        evaluation,
        ApprovalEvaluation::RequiresApproval {
            reason: "destructive-shell is a dual-confirm class".to_string(),
            is_dual_confirm: true,
        },
        "a dual-confirm class outranks an allow pattern"
    );
}
