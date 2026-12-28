//! A developer-only preview of the renderer, drawn from fixed fixtures.
//!
//! The client has rendering tests, but no way to look at the shapes a terminal
//! actually shows: a warning banner, a cut tool line, a parked approval, a
//! message full of double-width characters. `horon-tui --gallery` opens the
//! production renderer on a set of built-in scenes and switches between them
//! with a key, so a layout change can be judged by eye as well as by assertion.
//!
//! The preview is deterministic on purpose. Each scene is rebuilt from an empty
//! [`App`] with every field a fixture sets written down here, the status line is
//! given a custom layout without the clock, and the transcript carries no
//! elapsed times beyond the ones a replayed call states, so the same scene at
//! the same width draws the same frame on every run. That is what makes a frame
//! worth comparing, and it is the only reason the timer segments are left out.
//!
//! Every scene puts one element into every state the design lists for it, so a
//! change to that element is judged against all of its cases at once.
//!
//! Nothing here reaches a daemon: no socket is opened, no session is read and
//! no settings file is loaded. A scene is a plain `App` in the state the
//! renderer expects, which is why the viewer can run on a machine that has
//! never started the harness. The glyph set and the colour depth follow
//! `HORON_TUI_SYMBOLS` and the colour signals (`HORON_TUI_APPEARANCE_COLORS`,
//! `NO_COLOR`, `COLORTERM`), so each fallback can be looked at as well.

use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};
use horon_agent_tool_types::LanguageSetting;

use crate::USAGE;
use crate::app::App;
use crate::settings::Settings;
use crate::statusline::{Layout, Preset, SegmentId, TokenTotals};
use crate::theme::SymbolPreset;
use crate::theme::depth::{ColorDepth, ColorSetting, adapt};

mod overlay_scenes;
mod scenes;

use self::overlay_scenes::{
    info, picker_empty, picker_failed, picker_loading, picker_models, picker_sessions, settings, settings_editing,
    side_done, side_failed, side_starting, side_streaming,
};
use self::scenes::{
    a2ui, approval, approval_diff, ask, attachments, bash, charts, code, context_report, conversation, diff,
    empty_values, error, input_multiline, korean_long, markdown, mention_popup, narrow, notices, prompt, queue,
    reconnecting, scroll_held, slash, slash_empty, statusline_usage, streaming, subagents, tables, thinking, todos,
    tools, tools_expanded, tools_output, tools_states, unicode, welcome,
};

/// The scene shown when `--gallery` names none.
pub const FIRST: &str = "conversation";

/// One built-in scene: a name for the command line and the fixture behind it.
pub struct Scene {
    /// The name `--gallery=<name>` accepts.
    pub name: &'static str,
    /// Writes the scene into an app that is otherwise empty.
    fill: fn(&mut App),
}

const fn scene(name: &'static str, fill: fn(&mut App)) -> Scene {
    Scene { name, fill }
}

/// The scenes in the order the gallery walks them.
pub const SCENES: &[Scene] = &[
    scene("welcome", welcome),
    scene("conversation", conversation),
    scene("streaming", streaming),
    scene("thinking", thinking),
    scene("markdown", markdown),
    scene("code", code),
    scene("tables", tables),
    scene("tools-states", tools_states),
    scene("tools-output", tools_output),
    scene("tools-expanded", tools_expanded),
    scene("tools", tools),
    scene("bash", bash),
    scene("diff", diff),
    scene("approval", approval),
    scene("approval-diff", approval_diff),
    scene("prompt", prompt),
    scene("ask", ask),
    scene("todos", todos),
    scene("subagents", subagents),
    scene("slash", slash),
    scene("slash-empty", slash_empty),
    scene("mention-popup", mention_popup),
    scene("input-multiline", input_multiline),
    scene("attachments", attachments),
    scene("queue", queue),
    scene("notices", notices),
    scene("error", error),
    scene("reconnecting", reconnecting),
    scene("scroll-held", scroll_held),
    scene("statusline-usage", statusline_usage),
    scene("context-report", context_report),
    scene("a2ui", a2ui),
    scene("picker-sessions", picker_sessions),
    scene("picker-models", picker_models),
    scene("picker-empty", picker_empty),
    scene("picker-loading", picker_loading),
    scene("picker-failed", picker_failed),
    scene("settings", settings),
    scene("settings-editing", settings_editing),
    scene("info", info),
    scene("side-starting", side_starting),
    scene("side-streaming", side_streaming),
    scene("side-done", side_done),
    scene("side-failed", side_failed),
    scene("unicode", unicode),
    scene("korean-long", korean_long),
    scene("charts", charts),
    scene("empty-values", empty_values),
    scene("narrow", narrow),
];

/// The scene names, in gallery order, for an error that names what is on offer.
pub fn names() -> String {
    SCENES.iter().map(|scene| scene.name).collect::<Vec<_>>().join(", ")
}

/// Build the fixture behind `name`, or `None` for an unknown scene.
///
/// The glyph set is `HORON_TUI_SYMBOLS` when it names one and the theme's own
/// otherwise; the colour depth is `HORON_TUI_APPEARANCE_COLORS` when it names
/// one and what the terminal's signals say otherwise (`NO_COLOR` gives none).
pub fn fixture(name: &str) -> Option<App> {
    fixture_with_language(name, None)
}

/// Build the fixture behind `name` with an explicit CLI `--language` override.
pub(crate) fn fixture_with_language(name: &str, language: Option<LanguageSetting>) -> Option<App> {
    // `var_os`: an unset variable and one that is not text both leave the
    // choice to the theme, as the client itself does.
    let preset = std::env::var_os("HORON_TUI_SYMBOLS").and_then(|value| value.to_str().and_then(SymbolPreset::parse));
    let depth = std::env::var_os("HORON_TUI_APPEARANCE_COLORS")
        .and_then(|value| value.to_str().and_then(ColorSetting::parse))
        .unwrap_or(ColorSetting::Auto)
        .resolve();
    build(name, preset, depth, language)
}

/// The fixture behind `name` drawn with a given glyph set, colour depth, and
/// optional language override.
///
/// The app carries no event source and no settings file: every value the
/// renderer reads is set here, so the frame depends on the scene, the width,
/// the glyph set, the depth, and the requested language alone.
fn build(
    name: &str,
    preset: Option<SymbolPreset>,
    depth: ColorDepth,
    language: Option<LanguageSetting>,
) -> Option<App> {
    let index = SCENES.iter().position(|scene| scene.name == name)?;
    let scene = SCENES.get(index)?;
    // The bridge's receiver is kept in the app but never polled: the viewer has
    // no thread to talk to, and dropping the sender keeps it that way.
    let (_sender, receiver) = std::sync::mpsc::channel();
    let mut app = App::new("gallery".to_string(), receiver);
    app.settings = Settings::defaults();
    if let Some(setting) = language {
        let detected = horon_agent_sdk::api::detect_system_language();
        app.detected_language = detected;
        app.language_setting = setting;
        app.language = setting.resolve(detected);
        app.commands.set_language(app.language);
    }
    if let Some(preset) = preset {
        app.symbols = preset.symbols();
    }
    app.theme = adapt(&app.theme, depth);
    app.transcript.set_show_reasoning(true);
    app.transcript.set_tool_output_lines(8);
    // Fixed rather than the machine's: the path segment shortens against the
    // home directory, and two machines would otherwise draw different rows.
    app.home = Some("/Users/dev".to_string());
    app.cwd = Some("/Users/dev/projects/horon-agent".to_string());
    app.provider = Some("deepseek".to_string());
    app.model = Some("deepseek-chat".to_string());
    app.reasoning_effort = Some("high".to_string());
    app.session_id = Some("01J9GALLERYFIXTURE".to_string());
    app.session_status = Some("idle".to_string());
    app.tokens = Some(TokenTotals {
        input: 18_432,
        output: 1_210,
        cache_read: 12_800,
        cache_creation: 0,
    });
    // The default preset ends with the clock, which no two runs share. The same
    // segments without it keep the line whole and the frame comparable.
    app.statusline = Layout {
        preset: Preset::Custom,
        left: vec![SegmentId::Status, SegmentId::Model, SegmentId::Path],
        right: vec![SegmentId::Tokens, SegmentId::ContextPct, SegmentId::Pending],
        path_max: 32,
        context_window: 200_000,
    };
    // The start screen is the empty transcript and the tool states are counted
    // in rows, so those two carry their name in the window title alone.
    if !matches!(scene.name, "welcome" | "tools-states") {
        let sep = app.symbols.separator;
        app.transcript.push_notice(format!(
            "gallery {sep} {} {sep} {}/{}",
            scene.name,
            index + 1,
            SCENES.len()
        ));
    }
    (scene.fill)(&mut app);
    if let Some(overlay) = app.overlay.as_mut() {
        overlay.set_language(app.language, app.detected_language);
    }
    if let Some(picker) = app.picker.as_mut() {
        picker.set_language(app.language);
    }
    if let Some(info) = app.info.as_mut() {
        info.set_language(app.language);
    }
    if let Some(side) = app.side.as_mut() {
        side.set_language(app.language);
    }
    Some(app)
}

/// Render one scene into a headless terminal of the given size.
///
/// Tests compare frames through the same `draw` entry point the viewer uses, so
/// a frame a test pins is the frame a person sees at that width. It is test-only
/// because the viewer draws into a real terminal instead.
#[cfg(test)]
pub fn frame(name: &str, width: u16, height: u16, preset: SymbolPreset, depth: ColorDepth) -> std::io::Result<String> {
    frame_with_language(name, width, height, preset, depth, None)
}

#[cfg(test)]
pub(crate) fn frame_with_language(
    name: &str,
    width: u16,
    height: u16,
    preset: SymbolPreset,
    depth: ColorDepth,
    language: Option<LanguageSetting>,
) -> std::io::Result<String> {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let Some(mut app) = build(name, Some(preset), depth, language) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("unknown gallery scene: {name}"),
        ));
    };
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).map_err(std::io::Error::other)?;
    crate::draw(&mut terminal, &mut app).map_err(std::io::Error::other)?;
    Ok(format!("{}", terminal.backend()))
}

#[cfg(test)]
pub(crate) fn buffer_for(
    name: &str,
    width: u16,
    height: u16,
    preset: SymbolPreset,
    depth: ColorDepth,
    theme_name: &str,
    language: Option<LanguageSetting>,
) -> std::io::Result<(ratatui::buffer::Buffer, String)> {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let Some(mut app) = build(name, Some(preset), depth, language) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("unknown gallery scene: {name}"),
        ));
    };
    if theme_name != "dark" {
        let source = crate::theme::builtin_source(theme_name)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, theme_name))?;
        let parsed = crate::theme::schema::parse(source, theme_name).map_err(std::io::Error::other)?;
        app.theme = adapt(&parsed, depth);
    }
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).map_err(std::io::Error::other)?;
    crate::draw(&mut terminal, &mut app).map_err(std::io::Error::other)?;
    let rendered = format!("{}", terminal.backend());
    let buffer = terminal.backend().buffer().clone();
    Ok((buffer, rendered))
}

/// The window title for one scene.
fn scene_label(name: &str) -> String {
    format!("gallery: {name}")
}

/// Show the gallery in the terminal and wait for a key to leave.
///
/// The exit is the client's own: [`crate::terminal::restore`] puts back every
/// mode the alternate screen and raw mode took, so a viewer that ends here
/// leaves the shell the way `/quit` does.
pub fn run(start: &str) -> i32 {
    run_with_options(start, true, None)
}

pub(crate) fn run_with_options(start: &str, title_enabled: bool, language: Option<LanguageSetting>) -> i32 {
    let Some(mut index) = SCENES.iter().position(|scene| scene.name == start) else {
        eprintln!("horon-tui: unknown gallery scene: {start}");
        eprintln!("horon-tui: scenes: {}", names());
        eprint!("{USAGE}");
        return 2;
    };
    let mut app = match fixture_with_language(start, language) {
        Some(app) => app,
        None => return 2,
    };
    println!(
        "horon-tui gallery: {} scenes; n/p or the arrow keys switch, q leaves.",
        SCENES.len()
    );
    let mut terminal = match ratatui::try_init() {
        Ok(terminal) => terminal,
        Err(error) => {
            ratatui::restore();
            eprintln!("horon-tui: cannot open a terminal: {error}");
            return 1;
        }
    };
    // The frame says nothing about which fixture it is, so the window title
    // does. `terminal::restore` pops this entry on the way out, the same pair
    // the interactive client pushes and pops.
    let mut title = crate::title::WindowTitle::stdout(title_enabled);
    title.set_ascii(app.symbols.separator.is_ascii());
    if title.enabled()
        && let Err(error) = title.start(&scene_label(SCENES[index].name))
    {
        app.warn(format!("title: {error}"));
    }
    let mut code = 0;
    // A frame is drawn when something shows differently, as the client itself
    // does: an idle viewer shares no clock with the screen, so redrawing on
    // every poll would repaint an unchanged frame five times a second.
    let mut redraw = true;
    loop {
        if redraw {
            if let Err(message) = crate::draw(&mut terminal, &mut app) {
                eprintln!("horon-tui: {message}");
                code = 1;
                break;
            }
            redraw = false;
        }
        match crossterm::event::poll(std::time::Duration::from_millis(200)) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(error) => {
                eprintln!("horon-tui: cannot read the keyboard: {error}");
                code = 1;
                break;
            }
        }
        let event = match crossterm::event::read() {
            Ok(event) => event,
            Err(error) => {
                eprintln!("horon-tui: cannot read the keyboard: {error}");
                code = 1;
                break;
            }
        };
        let key = match event {
            crossterm::event::Event::Key(key) => key,
            // The next frame is laid out at the new size; a paste and a mouse
            // report have nothing to act on here.
            crossterm::event::Event::Resize(_, _) => {
                redraw = true;
                continue;
            }
            _ => continue,
        };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        let step = match key.code {
            KeyCode::Char('q') | KeyCode::Esc => break,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
            KeyCode::Char('n') | KeyCode::Right | KeyCode::Tab | KeyCode::Enter => 1,
            KeyCode::Char('p') | KeyCode::Left | KeyCode::BackTab => -1,
            _ => 0,
        };
        if step == 0 {
            continue;
        }
        let count = SCENES.len();
        index = if step > 0 {
            (index + 1) % count
        } else {
            (index + count - 1) % count
        };
        // The index was taken modulo the scene count, so it names a scene.
        let scene = &SCENES[index];
        match fixture_with_language(scene.name, language) {
            Some(next) => {
                app = next;
                if title.enabled()
                    && let Err(error) = title.show(&scene_label(scene.name))
                {
                    app.warn(format!("title: {error}"));
                }
            }
            None => {
                // Unreachable while every scene has a fixture; a viewer that
                // cannot build the next scene leaves rather than freeze on a
                // stale frame.
                code = 1;
                break;
            }
        }
        redraw = true;
    }
    crate::terminal::restore(title.state_supported());
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prompts::Prompt;
    use crate::transcript::{Decision, Item, TURN_ENDED, TURN_STOPPED, ToolState};

    const EXPECTED: &[&str] = &[
        "welcome",
        "conversation",
        "streaming",
        "thinking",
        "markdown",
        "code",
        "tables",
        "tools-states",
        "tools-output",
        "tools-expanded",
        "tools",
        "bash",
        "diff",
        "approval",
        "approval-diff",
        "prompt",
        "ask",
        "todos",
        "subagents",
        "slash",
        "slash-empty",
        "mention-popup",
        "input-multiline",
        "attachments",
        "queue",
        "notices",
        "error",
        "reconnecting",
        "scroll-held",
        "statusline-usage",
        "context-report",
        "a2ui",
        "picker-sessions",
        "picker-models",
        "picker-empty",
        "picker-loading",
        "picker-failed",
        "settings",
        "settings-editing",
        "info",
        "side-starting",
        "side-streaming",
        "side-done",
        "side-failed",
        "unicode",
        "korean-long",
        "charts",
        "empty-values",
        "narrow",
    ];

    fn tool_states(name: &str) -> Vec<(String, bool, ToolState)> {
        let app = fixture(name).expect("a known scene");
        app.transcript
            .items()
            .iter()
            .filter_map(|item| match item {
                Item::Tool(call) => Some((call.call_id.clone(), call.executing, call.state.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_gallery_walks_every_scene_the_design_lists_in_order() {
        let names: Vec<&str> = SCENES.iter().map(|scene| scene.name).collect();
        assert_eq!(names, EXPECTED);
        assert!(names.contains(&FIRST));
    }

    #[test]
    fn every_scene_draws_at_a_wide_and_a_small_size_in_both_glyph_sets() {
        for scene in SCENES {
            for (width, height) in [(120, 40), (60, 20)] {
                for preset in [SymbolPreset::Unicode, SymbolPreset::Ascii] {
                    let drawn = frame(scene.name, width, height, preset, ColorDepth::TrueColor);
                    assert!(
                        drawn.is_ok(),
                        "{} at {width}x{height} in {}: {drawn:?}",
                        scene.name,
                        preset.as_str()
                    );
                }
            }
        }
    }

    #[test]
    fn every_scene_draws_in_each_colour_depth() {
        for scene in SCENES {
            for depth in [ColorDepth::Ansi256, ColorDepth::Ansi16, ColorDepth::None] {
                let drawn = frame(scene.name, 100, 30, SymbolPreset::Unicode, depth);
                assert!(drawn.is_ok(), "{} at {depth:?}: {drawn:?}", scene.name);
            }
        }
    }

    #[test]
    fn an_unknown_scene_is_refused_with_exit_code_two_and_every_scene_is_named() {
        assert_eq!(run_with_options("nope", false, None), 2);
        assert!(frame("nope", 80, 24, SymbolPreset::Unicode, ColorDepth::TrueColor).is_err());
        let listed = names();
        for scene in EXPECTED {
            assert!(listed.contains(scene), "{scene} is missing from {listed}");
        }
    }

    #[test]
    fn the_start_screen_is_an_empty_conversation() {
        let app = fixture("welcome").expect("a known scene");
        assert!(app.transcript.items().is_empty());
    }

    #[test]
    fn the_tool_scene_holds_one_call_in_each_of_the_twelve_states() {
        let calls = tool_states("tools-states");
        let state = |id: &str| {
            calls
                .iter()
                .find(|(call, _, _)| call == id)
                .unwrap_or_else(|| panic!("call {id} is missing"))
        };
        // Preparing is a running call the harness has not started executing.
        assert!(matches!(state("s-prep"), (_, false, ToolState::Running)));
        assert!(matches!(state("s-run"), (_, true, ToolState::Running)));
        assert!(matches!(state("s-done"), (_, _, ToolState::Done)));
        assert!(matches!(state("s-empty"), (_, _, ToolState::Done)));
        assert!(matches!(state("s-failed"), (_, _, ToolState::Failed(message)) if message == "exit status 101"));
        assert!(matches!(state("s-wait"), (_, _, ToolState::Waiting(_))));
        assert!(matches!(
            state("s-allowed"),
            (_, _, ToolState::Settled(Decision::Allowed, _))
        ));
        assert!(matches!(
            state("s-always"),
            (_, _, ToolState::Settled(Decision::AllowedAlways, _))
        ));
        assert!(matches!(
            state("s-denied"),
            (_, _, ToolState::Settled(Decision::Denied, _))
        ));
        assert!(matches!(
            state("s-none"),
            (_, _, ToolState::Settled(Decision::Unanswered, _))
        ));
        assert!(matches!(state("s-stop"), (_, _, ToolState::Failed(message)) if message == TURN_STOPPED));
        assert!(matches!(state("s-end"), (_, _, ToolState::Failed(message)) if message == TURN_ENDED));
    }

    #[test]
    fn the_prompt_scenes_park_their_approvals_beside_the_calls_they_cover() {
        for name in ["approval", "approval-diff", "prompt", "narrow"] {
            let app = fixture(name).expect("a known scene");
            assert!(
                matches!(app.prompt, Some(Prompt::Approval(_))),
                "{name} has no approval"
            );
        }
        let app = fixture("approval").expect("a known scene");
        assert_eq!(app.waiting_prompts.len(), 1);
        assert!(app.transcript.argument_summary_for_request("req-7").is_some());
        assert!(matches!(
            fixture("ask").and_then(|app| app.prompt),
            Some(Prompt::Ask(_))
        ));
    }

    #[test]
    fn gallery_honors_explicit_language_override() {
        let ko = Some(LanguageSetting::Explicit(horon_agent_tool_types::Language::Ko));
        let approval = frame_with_language("approval", 80, 24, SymbolPreset::Unicode, ColorDepth::TrueColor, ko)
            .expect("korean approval frame");
        assert!(approval.contains("승인 필요"), "{approval}");
        let settings = frame_with_language("settings", 100, 30, SymbolPreset::Unicode, ColorDepth::TrueColor, ko)
            .expect("korean settings frame");
        assert!(settings.contains("설정"), "{settings}");
    }

    #[test]
    fn attachment_thumbnails_honor_color_depth_without_leaking_rgb() {
        use ratatui::style::Color;
        let base_theme = crate::theme::Theme::default();
        let symbols = SymbolPreset::Unicode.symbols();
        let app = fixture("attachments").expect("attachments fixture");

        for depth in [ColorDepth::None, ColorDepth::Ansi16, ColorDepth::Ansi256] {
            let adapted = adapt(&base_theme, depth);
            let lines = app
                .attachments
                .band_lines(app.input.numbers(), 80, symbols, &adapted, app.language);
            assert!(!lines.is_empty(), "{depth:?} drew no attachment band");
            for line in lines {
                for span in line.spans {
                    for color in [span.style.fg, span.style.bg].into_iter().flatten() {
                        match depth {
                            ColorDepth::None => {
                                assert_eq!(color, Color::Reset, "ColorDepth::None leaked {color:?}");
                            }
                            ColorDepth::Ansi16 => {
                                assert!(
                                    !matches!(color, Color::Rgb(..))
                                        && !matches!(color, Color::Indexed(idx) if idx >= 16),
                                    "ColorDepth::Ansi16 leaked {color:?}"
                                );
                            }
                            ColorDepth::Ansi256 => {
                                assert!(!matches!(color, Color::Rgb(..)), "ColorDepth::Ansi256 leaked {color:?}");
                            }
                            ColorDepth::TrueColor => {}
                        }
                    }
                }
            }
        }
    }
}
