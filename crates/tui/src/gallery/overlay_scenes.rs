//! The gallery's overlay scenes: the pickers, the settings screen, the
//! information panel and the side question, each in every state it has.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::App;
use crate::overlays::info::InfoOverlay;
use crate::overlays::picker::{Kind, Picker, Row};
use crate::overlays::settings::SettingsOverlay;
use crate::overlays::side::SideOverlay;

/// Stored sessions: a current one, a pinned one, wide titles and long ones.
pub(super) fn picker_sessions(app: &mut App) {
    let rows = vec![
        Row::new("Redesign the terminal UI", "01J9A")
            .with_detail("3 min ago")
            .marked(true),
        Row::new("Fix the reconnect loop", "01J9B")
            .with_detail("2 h ago")
            .pinned(true),
        Row::new(
            "한글 입력이 깨지는 문제를 조사하고 폭 계산을 고치는 긴 세션 제목",
            "01J9C",
        )
        .with_detail("yesterday"),
        Row::new(
            "A session whose title is far longer than any picker is wide, so it has to be cut with an ellipsis",
            "01J9D",
        )
        .with_detail("3 days ago"),
        Row::new("漢字と🙂 テスト", "01J9E").with_detail("last week"),
        Row::new("Benchmark the frame profile", "01J9F").with_detail("2 weeks ago"),
        Row::new("Docs pass", "01J9G").with_detail("a month ago"),
        Row::new("Release notes", "01J9H").with_detail("2 months ago"),
        Row::new("Clean the worktrees", "01J9I").with_detail("3 months ago"),
        Row::new("Try the new theme", "01J9J").with_detail("3 months ago"),
        Row::new("Memory parity", "01J9K").with_detail("4 months ago"),
        Row::new("Bridge retries", "01J9L").with_detail("5 months ago"),
    ];
    app.picker = Some(Picker::at(
        Kind::Sessions,
        "Resume a session",
        rows,
        "no sessions stored",
        2,
    ));
}

/// The models the session can switch to, filtered by what was typed.
pub(super) fn picker_models(app: &mut App) {
    let rows = vec![
        Row::new("deepseek-chat", "deepseek-chat")
            .with_detail("128K · $0.27/M")
            .marked(true),
        Row::new("deepseek-reasoner", "deepseek-reasoner").with_detail("128K · $0.55/M"),
        Row::new("claude-sonnet-5-5", "claude-sonnet-5-5").with_detail("1M · $3/M"),
        Row::new("claude-haiku-5-5", "claude-haiku-5-5").with_detail("200K · $0.8/M"),
        Row::new("gpt-5-mini", "gpt-5-mini").with_detail("400K · $0.25/M"),
    ];
    let mut picker = Picker::new(Kind::Models, "Switch model", rows, "no models");
    for character in "chat".chars() {
        picker.on_key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE));
    }
    app.picker = Some(picker);
}

/// A list with nothing to offer.
pub(super) fn picker_empty(app: &mut App) {
    app.picker = Some(Picker::new(
        Kind::Sessions,
        "Resume a session",
        Vec::new(),
        "no sessions stored for this directory",
    ));
}

/// A list whose rows are still on their way from the harness.
pub(super) fn picker_loading(app: &mut App) {
    app.picker = Some(Picker::loading(
        Kind::Models,
        "Switch model",
        "asking the harness for its models…",
    ));
}

/// A list whose rows could not be had: it says why in place of them.
pub(super) fn picker_failed(app: &mut App) {
    let mut picker = Picker::loading(Kind::Models, "Switch model", "the harness reported no models");
    picker.fail("models: the harness refused the request: 503 Service Unavailable");
    app.picker = Some(picker);
}

/// The settings screen with a value open for editing.
pub(super) fn settings_editing(app: &mut App) {
    settings(app);
    if let Some(overlay) = app.overlay.as_mut() {
        overlay.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    }
}

/// The settings screen on a tab with toggles, choices and numbers.
pub(super) fn settings(app: &mut App) {
    let mut overlay = SettingsOverlay::with_settings(
        std::path::PathBuf::from("/Users/dev/.horon-agent/themes"),
        &app.settings,
    );
    overlay.select_tab("Appearance");
    app.overlay = Some(overlay);
}

/// The information panel: a report longer than the panel, with wide text.
pub(super) fn info(app: &mut App) {
    let rows = (1..=40)
        .map(|n| {
            format!(
                "row {n:02}  session 01J9GALLERY{n:02}  모델 deepseek-chat  漢字 {}",
                n * 913
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    app.info = Some(InfoOverlay::new("session info", format!("Session\n\n{rows}\n")));
}

/// A side question sent and not yet started by the harness.
pub(super) fn side_starting(app: &mut App) {
    app.side = Some(SideOverlay::starting(
        3,
        "which glyph does the ascii preset draw for an ended call?".to_string(),
        None,
    ));
}

/// A side question while its answer streams in.
pub(super) fn side_streaming(app: &mut App) {
    let mut side = SideOverlay::starting(
        1,
        "why does the dock hide its hint row on short terminals?".to_string(),
        None,
    );
    side.started("side-1".to_string());
    side.progress("reading crates/tui/src/layout.rs".to_string());
    side.append("The dock switches to its frameless form below fourteen rows, ");
    side.append("and the hint moves into the border only when the box is drawn");
    app.side = Some(side);
}

/// A side question that was answered.
pub(super) fn side_done(app: &mut App) {
    let mut side = SideOverlay::starting(
        2,
        "why does the dock hide its hint row on short terminals?".to_string(),
        None,
    );
    side.started("side-2".to_string());
    side.done(
        "Below fourteen rows the dock keeps today's frameless layout: a status row, the draft rows and a hint row.\n\nOnly the boxed form folds the hint into its bottom border."
            .to_string(),
    );
    app.side = Some(side);
}

/// A side question that failed.
pub(super) fn side_failed(app: &mut App) {
    let mut side = SideOverlay::starting(
        3,
        "why does the dock hide its hint row on short terminals?".to_string(),
        None,
    );
    side.failed("the side question could not start: connection refused (/run/user/501/horon/agent.sock)".to_string());
    app.side = Some(side);
}
