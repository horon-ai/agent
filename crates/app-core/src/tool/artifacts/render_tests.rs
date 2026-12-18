use super::*;

const BUDGET: usize = 48 * 1024;
const DEFAULT_SETTINGS: crate::config::ArtifactOutputConfig = crate::config::ArtifactOutputConfig {
    spill_threshold_kib: None,
    head_kib: None,
    tail_kib: None,
    tail_lines: None,
    file_cap_mib: None,
};

#[test]
fn preview_column_cap_keeps_utf8_and_retains_original() {
    let _home = super::tests::IsolatedHome::new();
    let text = "가나다라마\r\nok\r\n";
    let out = preview(
        "width",
        "bash",
        text,
        BUDGET,
        4,
        crate::config::SecretsMode::Off,
        &DEFAULT_SETTINGS,
    )
    .unwrap();
    assert!(out.starts_with("가나다…\r\nok\r\n"));
    let (_, address) = out.split_once("artifact://").unwrap();
    let (id, _) = address.split_once('"').unwrap();
    assert_eq!(load("width", id.parse().unwrap()).unwrap(), text);
}

#[test]
fn shared_output_budget_limits_preview_and_retains_original() {
    let _home = super::tests::IsolatedHome::new();
    let text = format!("first\n{}penultimate\nlast\n", "body\n".repeat(400));
    let settings = crate::config::ArtifactOutputConfig {
        spill_threshold_kib: Some(1),
        head_kib: Some(0),
        tail_kib: Some(usize::MAX),
        tail_lines: Some(1),
        file_cap_mib: Some(1),
    };
    let out = preview(
        "budget",
        "bash",
        &text,
        BUDGET,
        0,
        crate::config::SecretsMode::Off,
        &settings,
    )
    .unwrap();
    assert!(
        out.starts_with("[horon:") && out.ends_with("\nlast\n") && out.len() <= 1024,
        "{out}"
    );
    assert!(!out.contains("penultimate"));
    let (_, address) = out.split_once("artifact://").unwrap();
    let (id, _) = address.split_once('"').unwrap();
    assert_eq!(load("budget", id.parse().unwrap()).unwrap(), text);

    let json = format!("{{\"text\":\"{}\"}}", "x".repeat(1500));
    assert!(
        preview(
            "budget",
            "mcp",
            &json,
            BUDGET,
            0,
            crate::config::SecretsMode::Off,
            &settings
        )
        .is_none()
    );
}
