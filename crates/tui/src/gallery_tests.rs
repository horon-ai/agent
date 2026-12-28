//! Every gallery scene, at every size the design names, in both glyph sets.
//!
//! The gallery is the catalogue of what the screen can show: each scene puts
//! one element into each of its states. Drawing all of them at four sizes and
//! with the unicode and ascii presets is what proves the redesign holds up
//! where it is narrow, short or limited to ASCII, and the checks below pin the
//! promises a reader relies on: every state of a tool call says its word, an
//! approval never hides the command it asks about, and the ascii preset draws
//! its structure with ASCII alone.

use crate::gallery::{self, SCENES};
use crate::theme::SymbolPreset;
use crate::theme::depth::ColorDepth;

/// The terminal sizes the design is checked at: the smallest it promises a
/// layout for, the classic default, a laptop pane and a wide monitor.
const SIZES: [(u16, u16); 4] = [(60, 20), (80, 24), (120, 40), (160, 48)];

/// Whether `character` is a structure glyph the ascii preset must never draw:
/// box lines, blocks, braille spinners, arrows, and the unicode state marks.
fn is_structure_glyph(character: char) -> bool {
    matches!(character as u32, 0x2500..=0x257F | 0x2580..=0x259F | 0x2800..=0x28FF | 0x2190..=0x21FF)
        || matches!(character, '✓' | '✕' | '⊘' | '❯' | '…')
}

/// The structure glyphs a scene's own text contains, which the ascii preset
/// draws as written: they are what the conversation says, not how the screen
/// is built.
fn content_glyphs(scene: &str) -> &'static [char] {
    match scene {
        // The reader sent a message that is only an ellipsis.
        "empty-values" => &['…'],
        // An attached image's thumbnail: its pixels are half blocks, the
        // picture itself rather than the card around it.
        "attachments" => &['▀'],
        // Scene prose content containing Korean middots or em-dashes.
        "korean-long" => &['·', '—'],
        "charts" => &['·'],
        _ => &[],
    }
}

fn frame(scene: &str, width: u16, height: u16, preset: SymbolPreset) -> String {
    gallery::frame(scene, width, height, preset, ColorDepth::TrueColor)
        .unwrap_or_else(|error| panic!("{scene} at {width}x{height} {preset:?}: {error}"))
}

#[test]
fn every_scene_draws_at_every_size_in_both_glyph_sets() {
    let mut found = Vec::new();
    for scene in SCENES {
        for (width, height) in SIZES {
            for preset in [SymbolPreset::Unicode, SymbolPreset::Ascii] {
                let screen = frame(scene.name, width, height, preset);
                assert!(
                    !screen.trim().is_empty(),
                    "{} {width}x{height} {preset:?} is blank",
                    scene.name
                );
                if preset == SymbolPreset::Ascii {
                    let allowed = content_glyphs(scene.name);
                    let mut stray: Vec<char> = screen
                        .chars()
                        .filter(|character| is_structure_glyph(*character) && !allowed.contains(character))
                        .collect();
                    stray.sort_unstable();
                    stray.dedup();
                    if !stray.is_empty() {
                        found.push(format!("{} {width}x{height}: {stray:?}", scene.name));
                    }
                }
            }
        }
    }
    assert!(
        found.is_empty(),
        "ascii frames drew structure glyphs:\n{}",
        found.join("\n")
    );
}

/// A wide character (Hangul, Han, an emoji) covers two cells; anything later
/// drawn into the second one would cut it in half. The test backend lists the
/// cells a wide character hides, and in every frame each of them is blank.
#[test]
fn no_frame_draws_over_half_of_a_wide_character() {
    const HIDDEN: &str = " Hidden by multi-width symbols: ";
    let mut found = Vec::new();
    for scene in SCENES {
        for (width, height) in SIZES {
            for preset in [SymbolPreset::Unicode, SymbolPreset::Ascii] {
                let screen = frame(scene.name, width, height, preset);
                for (row, line) in screen.lines().enumerate() {
                    let Some((_, hidden)) = line.split_once(HIDDEN) else {
                        continue;
                    };
                    let blank = hidden.matches(", \" \")").count() + hidden.matches(", \"\")").count();
                    if hidden.matches('(').count() != blank {
                        found.push(format!("{} {width}x{height} {preset:?} row {row}: {line}", scene.name));
                    }
                }
            }
        }
    }
    assert!(found.is_empty(), "wide characters drawn over:\n{}", found.join("\n"));
    let korean = frame("korean-long", 120, 40, SymbolPreset::Unicode);
    for words in ["이모지 줄바꿈: 이미 해결됨", "漢字와 ASCII가 섞여도"] {
        assert!(korean.contains(words), "korean-long lacks {words:?}:\n{korean}");
    }
}

#[test]
fn every_tool_state_says_its_word() {
    let screen = frame("tools-states", 120, 40, SymbolPreset::Unicode);
    for word in [
        "preparing",
        "running",
        "failed",
        "needs approval",
        "allowed always",
        "allowed",
        "denied",
        "not answered",
        "cancelled",
        "ended",
        "no output",
    ] {
        assert!(screen.contains(word), "tools-states lacks {word:?}:\n{screen}");
    }
}

#[test]
fn an_approval_on_a_small_terminal_shows_its_whole_command() {
    let screen = frame("approval", 60, 20, SymbolPreset::Unicode);
    assert!(screen.contains("approval needed"), "{screen}");
    // The command wraps across rows; every piece of it is on screen.
    for piece in [
        "cargo publish --dry-run --locked -p horon-tui",
        "--allow-dirty",
        "/tmp/publish-preview.txt",
        "origin/main..HEAD",
        "crates/agent-sdk",
    ] {
        assert!(screen.contains(piece), "the approval hides {piece:?}:\n{screen}");
    }
}

#[test]
fn narrow_accessible_color_depth_light_ascii_korean_sweep_holds_every_invariant() {
    use horon_agent_tool_types::{Language, LanguageSetting};
    use ratatui::style::Color;

    const NARROW_SIZES: [(u16, u16); 2] = [(24, 12), (32, 14)];
    const HIDDEN: &str = " Hidden by multi-width symbols: ";
    let ko = Some(LanguageSetting::Explicit(Language::Ko));

    let mut color_leaks = Vec::new();
    let mut wide_splits = Vec::new();
    let mut ascii_leaks = Vec::new();

    for scene in SCENES {
        for (width, height) in NARROW_SIZES {
            for (theme_name, depth, preset, lang) in [
                ("dark", ColorDepth::None, SymbolPreset::Ascii, ko),
                ("light", ColorDepth::Ansi16, SymbolPreset::Unicode, ko),
                ("light", ColorDepth::Ansi256, SymbolPreset::Unicode, None),
                ("minimal", ColorDepth::TrueColor, SymbolPreset::Ascii, None),
            ] {
                let (buffer, screen) = gallery::buffer_for(scene.name, width, height, preset, depth, theme_name, lang)
                    .unwrap_or_else(|err| panic!("{} {width}x{height} {theme_name} {depth:?}: {err}", scene.name));
                assert!(
                    !screen.trim().is_empty(),
                    "{} {width}x{height} {theme_name} {depth:?} rendered blank",
                    scene.name
                );

                // Check cell colors match active color depth.
                for y in 0..height {
                    for x in 0..width {
                        let cell = &buffer[(x, y)];
                        for color in [cell.fg, cell.bg] {
                            let bad = match depth {
                                ColorDepth::None => color != Color::Reset,
                                ColorDepth::Ansi16 => {
                                    matches!(color, Color::Rgb(..)) || matches!(color, Color::Indexed(idx) if idx >= 16)
                                }
                                ColorDepth::Ansi256 => matches!(color, Color::Rgb(..)),
                                ColorDepth::TrueColor => false,
                            };
                            if bad {
                                color_leaks.push(format!(
                                    "{} {width}x{height} {theme_name} {depth:?} ({x},{y}): {color:?}",
                                    scene.name
                                ));
                                break;
                            }
                        }
                    }
                }

                // Check no wide character is half-overwritten.
                for (row, line) in screen.lines().enumerate() {
                    if let Some((_, hidden)) = line.split_once(HIDDEN) {
                        let blank = hidden.matches(", \" \")").count() + hidden.matches(", \"\")").count();
                        if hidden.matches('(').count() != blank {
                            wide_splits.push(format!(
                                "{} {width}x{height} {theme_name} {preset:?} row {row}: {line}",
                                scene.name
                            ));
                        }
                    }
                }

                // Check ASCII preset draws no structure glyphs.
                if preset == SymbolPreset::Ascii {
                    let allowed = content_glyphs(scene.name);
                    let mut stray: Vec<char> = screen
                        .chars()
                        .filter(|ch| (is_structure_glyph(*ch) || matches!(*ch, '·' | '—')) && !allowed.contains(ch))
                        .collect();
                    stray.sort_unstable();
                    stray.dedup();
                    if !stray.is_empty() {
                        ascii_leaks.push(format!("{} {width}x{height} {theme_name}: {stray:?}", scene.name));
                    }
                }
            }
        }
    }

    assert!(color_leaks.is_empty(), "color depth leaks:\n{}", color_leaks.join("\n"));
    assert!(wide_splits.is_empty(), "wide char splits:\n{}", wide_splits.join("\n"));
    assert!(ascii_leaks.is_empty(), "ascii glyph leaks:\n{}", ascii_leaks.join("\n"));

    // A custom high-contrast JSON theme file loaded via ThemeLoader must parse
    // and adapt cleanly across TrueColor, 256-color, 16-color, and NO_COLOR at 24x12 and 32x14.
    let hc_dir = tempfile::tempdir().expect("temp themes dir");
    let hc_json = r##"{
        "name": "high-contrast",
        "colors": {
            "accent": "#ffff00", "border": "#ffffff", "muted": "#d0d0d0", "text": "#ffffff",
            "success": "#00ff00", "warning": "#ffaa00", "error": "#ff4444",
            "user_text": "#00ffff", "assistant_text": "#ffffff", "tool_title": "#ff77ff",
            "tool_running": "#ffaa00", "tool_done": "#00ff00", "tool_error": "#ff4444",
            "notice": "#d0d0d0", "prompt_border": "#ffff00", "prompt_text": "#ffffff",
            "selected_bg": "#0044aa", "status_bg": "#000000", "status_text": "#ffffff",
            "status_accent": "#ffff00", "surface": "#000000", "surface_raised": "#111111",
            "card_running": "#221a00", "card_error": "#2a0000", "card_waiting": "#1f1f00",
            "dim": "#bbbbbb", "heading": "#ffff00", "link": "#00ffff", "code": "#ff77ff",
            "diff_add_bg": "#003300", "diff_remove_bg": "#330000", "diff_add_emph": "#006600",
            "diff_remove_emph": "#660000", "syntax_keyword": "#ff77ff", "syntax_string": "#00ff00",
            "syntax_number": "#ffaa00", "syntax_comment": "#d0d0d0", "syntax_function": "#00ffff",
            "syntax_type": "#ffff00"
        },
        "symbols": { "preset": "ascii" }
    }"##;
    std::fs::write(hc_dir.path().join("high-contrast.json"), hc_json).expect("write high-contrast theme");
    let mut loader = crate::theme::ThemeLoader::in_dir(hc_dir.path().to_path_buf());
    let warnings = loader.apply_choice("high-contrast", None);
    assert!(warnings.is_empty(), "high-contrast theme warnings: {warnings:?}");
    let hc_theme = loader.theme().clone();
    let hc_symbols = *loader.symbols();
    assert!(
        hc_symbols.separator.is_ascii(),
        "high-contrast theme requested ascii symbols"
    );
    for depth in [
        ColorDepth::TrueColor,
        ColorDepth::Ansi256,
        ColorDepth::Ansi16,
        ColorDepth::None,
    ] {
        for (width, height) in NARROW_SIZES {
            let (_tx, rx) = std::sync::mpsc::channel();
            let mut app = crate::app::App::new("high-contrast".to_string(), rx);
            app.language = Language::Ko;
            app.theme = crate::theme::depth::adapt(&hc_theme, depth);
            app.symbols = hc_symbols;
            app.picker = Some(
                crate::overlays::picker::Picker::new(
                    crate::overlays::picker::Kind::Models,
                    "모델 전환",
                    vec![
                        crate::overlays::picker::Row::new("deepseek-chat", "deepseek-chat")
                            .with_detail("128K · $0.27/M")
                            .marked(true),
                    ],
                    "모델 없음",
                )
                .with_language(Language::Ko),
            );
            let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
            crate::draw(&mut terminal, &mut app).expect("draw high-contrast scene");
            let buf = terminal.backend().buffer();
            for y in 0..height {
                for x in 0..width {
                    let cell = &buf[(x, y)];
                    for color in [cell.fg, cell.bg] {
                        let bad = match depth {
                            ColorDepth::None => color != Color::Reset,
                            ColorDepth::Ansi16 => {
                                matches!(color, Color::Rgb(..)) || matches!(color, Color::Indexed(idx) if idx >= 16)
                            }
                            ColorDepth::Ansi256 => matches!(color, Color::Rgb(..)),
                            ColorDepth::TrueColor => false,
                        };
                        assert!(!bad, "high-contrast {depth:?} leaked {color:?} at ({x},{y})");
                    }
                }
            }
            let screen = format!("{}", terminal.backend());
            assert!(
                !screen.contains('·') && !screen.contains('…'),
                "high-contrast ASCII picker leaked Unicode chrome:\n{screen}"
            );
        }
    }
}

#[test]
fn narrow_korean_commands_and_statusline_ascii_render_cleanly_at_24x12_and_32x14() {
    use horon_agent_sdk::todo::TodoItem;
    use horon_agent_tool_types::{Language, LanguageSetting};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Color;

    let (_tx, rx) = std::sync::mpsc::channel();
    let mut app = crate::app::App::new("narrow-commands".to_string(), rx);
    app.language_setting = LanguageSetting::Explicit(Language::Ko);
    app.language = Language::Ko;
    app.commands.set_language(Language::Ko);
    app.symbols = SymbolPreset::Ascii.symbols();
    app.theme = crate::theme::depth::adapt(&crate::theme::Theme::default(), ColorDepth::None);
    app.session_id = Some("01J9NARROWKO".to_string());
    app.home = Some("/Users/dev".to_string());
    app.cwd = Some("/Users/dev/매우긴한글폴더이름/하위프로젝트/horon-agent".to_string());
    app.workspace_known = true;
    app.workspace_is_local = true;
    app.notes = crate::notes::NoteStore::memory();

    let assert_narrow_clean = |app: &mut crate::app::App, label: &str| {
        for (width, height) in [(24u16, 12u16), (32u16, 14u16)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
            crate::draw(&mut terminal, app).unwrap_or_else(|e| panic!("draw {label} {width}x{height}: {e}"));
            let buf = terminal.backend().buffer();
            for y in 0..height {
                for x in 0..width {
                    let cell = &buf[(x, y)];
                    assert_eq!(cell.fg, Color::Reset, "{label} NO_COLOR leaked fg at ({x},{y})");
                    assert_eq!(cell.bg, Color::Reset, "{label} NO_COLOR leaked bg at ({x},{y})");
                }
            }
            let text = format!("{}", terminal.backend());
            assert!(!text.trim().is_empty(), "{label} {width}x{height} rendered blank");
            assert!(!text.contains('·'), "{label} ASCII leaked middot:\n{text}");
            assert!(!text.contains('…'), "{label} ASCII leaked unicode ellipsis:\n{text}");
            assert!(!text.contains('⏎'), "{label} ASCII leaked unicode return mark:\n{text}");
        }
    };

    // Exercise /help, /note, /record status, /replay, /artifact, /stats, /mcp,
    // work notes, and a truncated A2UI card on the transcript pane at 24x12 and 32x14.
    app.transcript.push_user("좁은 화면에서 한글 명령어 점검");
    app.transcript.push_assistant("정상 응답입니다");
    app.run_local(crate::commands::Local::Help, "");
    assert_narrow_clean(&mut app, "/help");

    app.run_note("add 한글 메모 내용");
    app.run_note("list");
    app.run_record("status");
    app.run_replay("stop");
    app.run_local(crate::commands::Local::Artifact, "");
    let stats_report = horon_agent_sdk::UsageReport::default();
    app.transcript
        .push_notice(crate::i18n::format_stats(Language::Ko, &stats_report));
    let mcp_text = crate::i18n::format_mcp_report(
        Language::Ko,
        &crate::sdk_bridge::McpReport::List {
            servers: vec![crate::sdk_bridge::McpServerRow {
                name: "docs".into(),
                transport: "stdio".into(),
                enabled: true,
                connection: Some("failed".into()),
            }],
            unusable: Vec::new(),
        },
    );
    app.transcript
        .push_notice(crate::look::adapt_chrome(&mcp_text, &app.symbols).into_owned());
    app.work_notes.set_enabled(true);
    app.note_work(&horon_agent_sdk::api::ApiEvent::BackgroundProgress {
        session_id: "01J9NARROWKO".into(),
        task_id: "bg-1".into(),
        label: "빌드".into(),
        summary: "진행 중".into(),
        percent: None,
        done: false,
    });
    app.transcript
        .push_a2ui_card(crate::a2ui::A2uiCard::from_rendered_block(&format!(
            "[A2UI response]\n- {}",
            "가".repeat(260)
        )));
    assert_narrow_clean(&mut app, "transcript notices+stats+mcp+work_notes+a2ui");

    // `/session` info overlay at 24x12 and 32x14 (including the unsaved-file middot notice).
    app.info = Some(
        crate::overlays::info::InfoOverlay::new(
            crate::i18n::screen(Language::Ko, crate::i18n::ScreenKey::SessionInfoTitle),
            "세션 ID: 01J9NARROWKO\n파일: /tmp/events.jsonl (아직 디스크에 기록되지 않음 · 첫 메시지 이후 저장)\n제목: 좁은 폭 한글 세션\n폴더: /Users/dev/프로젝트",
        )
        .with_language(Language::Ko),
    );
    assert_narrow_clean(&mut app, "/session info overlay");
    app.info = None;

    // `/todo` picker with priority detail (`진행 중 | 높음`) and blocked todo panel.
    app.todos = crate::todo_panel::TodoPanel::from_snapshot(
        &[TodoItem {
            id: "t1".into(),
            content: "좁은 폭 할 일 점검".into(),
            status: "blocked".into(),
            priority: "high".into(),
            blocker: Some("승인 대기".into()),
            ..TodoItem::default()
        }],
        Some("rev-1".into()),
    );
    app.run_local(crate::commands::Local::Todo, "");
    if let Some(picker) = app.picker.as_mut() {
        picker.set_language(Language::Ko);
    }
    assert_narrow_clean(&mut app, "/todo picker");

    // `/archived` picker with session preview (`(디렉터리 없음) | 보관됨`).
    app.picker = Some(
        crate::overlays::picker::Picker::new(
            crate::overlays::picker::Kind::ArchivedSessions,
            "보관된 세션",
            vec![
                crate::overlays::picker::Row::new("01J9ARCHIVED", "보관된 한글 세션")
                    .with_detail("2m")
                    .with_preview(vec!["(디렉터리 없음) · 보관됨".into()]),
            ],
            "보관된 세션이 없습니다",
        )
        .with_language(Language::Ko),
    );
    assert_narrow_clean(&mut app, "/archived picker");
    app.picker = None;

    // Statusline path truncation + resources segment + status_line() in ASCII mode.
    assert!(
        !app.status_line().contains('·'),
        "ASCII status_line() leaked middot: {}",
        app.status_line()
    );
    let resources_text = crate::resources::segment_text(&[
        horon_agent_sdk::api::ToolProcessUsage {
            kind: "bash".into(),
            pid: 1,
            label: "bash".into(),
            cpu_percent: Some(30.0),
            memory_percent: Some(4.0),
            memory_bytes: 0,
            process_count: 1,
        },
        horon_agent_sdk::api::ToolProcessUsage {
            kind: "eval".into(),
            pid: 2,
            label: "eval".into(),
            cpu_percent: Some(2.0),
            memory_percent: Some(1.0),
            memory_bytes: 0,
            process_count: 1,
        },
    ]);
    let status_line = crate::statusline::render(
        &crate::statusline::StatusData {
            cwd: app.cwd.as_deref(),
            home: app.home.as_deref(),
            resources: Some(resources_text.as_str()),
            ..crate::statusline::StatusData::default()
        },
        &crate::statusline::Layout {
            preset: crate::statusline::Preset::Custom,
            left: vec![crate::statusline::SegmentId::Path],
            right: vec![crate::statusline::SegmentId::Resources],
            path_max: 20,
            context_window: 0,
        },
        &app.theme,
        app.symbols,
        52,
    );
    let rendered_path: String = status_line.spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(
        rendered_path.contains(".../"),
        "expected ASCII path ellipsis: {rendered_path:?}"
    );
    assert!(
        rendered_path.contains("bash 30%/4% | eval 2%/1%"),
        "expected ASCII resources separator: {rendered_path:?}"
    );
    assert!(
        !rendered_path.contains('…') && !rendered_path.contains('·'),
        "statusline leaked Unicode chrome: {rendered_path:?}"
    );

    // Settings overlay in search mode under ASCII must use `|`, never `·`.
    let mut settings_overlay = crate::overlays::settings::SettingsOverlay::with_settings(
        std::path::PathBuf::from("/tmp/themes"),
        &crate::settings::Settings::defaults(),
    );
    settings_overlay.set_language(Language::Ko, Language::Ko);
    settings_overlay.on_key(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Char('/'),
        crossterm::event::KeyModifiers::NONE,
    ));
    settings_overlay.on_key(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Char('s'),
        crossterm::event::KeyModifiers::NONE,
    ));
    app.overlay = Some(settings_overlay);
    let mut terminal = Terminal::new(TestBackend::new(32, 14)).expect("settings terminal");
    crate::draw(&mut terminal, &mut app).expect("draw narrow settings search");
    let settings_text = format!("{}", terminal.backend());
    assert!(
        !settings_text.contains('·'),
        "ASCII settings search leaked middot:\n{settings_text}"
    );
    assert!(
        !settings_text.contains('…'),
        "ASCII settings search leaked unicode ellipsis:\n{settings_text}"
    );

    // WindowTitle under ASCII symbol mode must emit `|` instead of `·` in OSC 0/2.
    app.cwd = Some("/tmp/work".to_string());
    app.title_state = true;
    app.pending_turn = true;
    let mut osc_buf = Vec::<u8>::new();
    let mut title = crate::title::Title::with_stack(&mut osc_buf, true, true);
    title.set_ascii(app.symbols.separator.is_ascii());
    let label = crate::window::label(&app, true);
    title.show(&label).expect("write ascii title");
    let osc_text = String::from_utf8(osc_buf).expect("valid utf8 osc");
    assert!(
        osc_text.contains("horon | work | running"),
        "unexpected ASCII OSC title: {osc_text:?}"
    );
    assert!(!osc_text.contains('·'), "ASCII OSC title leaked middot: {osc_text:?}");
}
