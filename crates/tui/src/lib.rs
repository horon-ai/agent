//! A terminal client for the horon-agent harness.
//!
//! `horon-tui` is a separate package and binary. It talks to the daemon only
//! through `horon-agent-sdk`, so the harness never links a terminal library and
//! a TUI bug cannot take down the server.
//!
//! The crate keeps its logic testable: [`app::App`] turns SDK events and
//! keystrokes into state, and rendering is a plain function over any
//! `ratatui` backend, so the tests draw into a `TestBackend` instead of a
//! terminal. [`run`] is the only entry point that touches the real terminal.

pub mod a2ui;
pub mod anchor;
pub mod app;
mod artifact;
pub mod attachments;
pub mod chart;
mod cli_args;
mod clipboard;
pub mod commands;
pub mod context;
mod dock;
mod edit_preview;
mod editor;
mod fuzzy;
pub mod gallery;
mod git_review;
pub mod help;
mod herdr;
#[path = "../../../packages/herdr-plugin/mod.rs"]
mod herdr_plugin;
pub mod history;
pub mod i18n;
pub mod input;
mod item_lines;
pub mod keyboard;
pub mod keys;
mod links;
mod loop_io;
mod markdown;
mod mentions;
pub mod notes;
#[path = "../../../packages/orca-plugin/mod.rs"]
mod orca;
pub mod overlays;
mod pane;
pub mod paste;
mod path_completion;
mod progress;
pub mod prompts;
pub mod recording;
pub mod report;
mod report_subagents;
mod resources;
mod resume_hint;
pub mod scroll;
pub mod sdk_bridge;
mod selection;
mod session_pins;
pub mod settings;
mod shell_highlight;
pub mod statusline;
mod subagent;
mod suggestions;
mod terminal;
pub mod theme;
pub mod timezone;
mod title;
pub mod todo_panel;
mod tool_expand;
pub mod tool_line;
pub mod transcript;
mod visual_blocks;
mod voice;
mod window;
mod work_notes;
mod wrap;

#[cfg(test)]
#[path = "attach_flow_tests.rs"]
mod attach_flow_tests;

#[cfg(test)]
#[path = "streaming_tests.rs"]
mod streaming_tests;

#[cfg(test)]
#[path = "tool_line_tests.rs"]
mod tool_line_tests;

#[cfg(test)]
#[path = "tool_expand_tests.rs"]
mod tool_expand_tests;

#[cfg(test)]
#[path = "title_tests.rs"]
mod title_tests;

#[cfg(test)]
#[path = "progress_tests.rs"]
mod progress_tests;

#[cfg(test)]
#[path = "turn_state_tests.rs"]
mod turn_state_tests;

#[cfg(test)]
#[path = "prompt_queue_tests.rs"]
mod prompt_queue_tests;

#[cfg(test)]
#[path = "todo_editor_tests.rs"]
mod todo_editor_tests;

#[cfg(test)]
#[path = "input_tests.rs"]
mod input_tests;

#[cfg(test)]
#[path = "app_settings_tests.rs"]
mod app_settings_tests;

#[cfg(test)]
#[path = "language_tests.rs"]
mod language_tests;

#[cfg(test)]
#[path = "scroll_tests.rs"]
mod scroll_tests;

#[cfg(test)]
#[path = "context_tests.rs"]
mod context_tests;

#[cfg(test)]
#[path = "recording_tests.rs"]
mod recording_tests;

#[cfg(test)]
mod report_subagents_tests;
#[cfg(test)]
#[path = "report_tests.rs"]
mod report_tests;

#[cfg(test)]
#[path = "markdown_tests.rs"]
mod markdown_tests;

#[cfg(test)]
#[path = "help_tests.rs"]
mod help_tests;

#[cfg(test)]
#[path = "artifact_tests.rs"]
mod artifact_tests;

#[cfg(test)]
#[path = "fuzzy_tests.rs"]
mod fuzzy_tests;

#[cfg(test)]
#[path = "path_completion_tests.rs"]
mod path_completion_tests;

#[cfg(test)]
#[path = "git_review_tests.rs"]
mod git_review_tests;

#[cfg(test)]
#[path = "voice_tests.rs"]
mod voice_tests;

#[cfg(test)]
#[path = "voice/live_tests.rs"]
mod live_tests;

use ratatui::Terminal;
use ratatui::backend::Backend;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::App;
use crate::pane::transcript_pane;
use crate::progress::Channels;
use crate::sdk_bridge::{Command, Runtime};
use crate::terminal::show_failure;
use crate::theme::changes::{self, ChangePalette};
use crate::theme::{Theme, ThemeLoader};
// The test modules reach this through `use super::*`; production code draws
// through `item_lines`, which takes the glyph set from the app itself.
#[cfg(test)]
use crate::theme::Symbols;
#[cfg(test)]
use crate::transcript::Item;

pub use cli_args::{Args, connect_options};
pub use help::USAGE;

/// Run the client and return the process exit code.
///
/// The arguments are the process arguments including `argv[0]`, which is
/// skipped. Taking them as a parameter instead of reading `std::env::args`
/// directly is what lets a test cover the parse-and-exit paths.
pub fn run<I>(args: I) -> i32
where
    I: IntoIterator<Item = std::ffi::OsString>,
{
    let arguments = args
        .into_iter()
        .skip(1)
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    let args = match Args::parse(arguments) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("horon-tui: {message}");
            eprint!("{USAGE}");
            return 2;
        }
    };
    if args.version {
        println!("horon-tui {}", horon_agent_build_meta::version());
        return 0;
    }
    if args.help {
        print!("{USAGE}");
        return 0;
    }
    // The gallery is a viewer over built-in fixtures, so it runs before
    // settings are read and before a socket is opened: a frame must not depend
    // on a file on the machine, and a broken settings file is not a reason to
    // hide the renderer.
    if let Some(scene) = args.gallery.as_deref() {
        return if args.no_title {
            gallery::run_with_title(scene, false)
        } else {
            gallery::run(scene)
        };
    }
    // Settings load before the connection so a broken settings file is
    // reported even when the daemon is unreachable.
    let (sources, note) = settings::Sources::from_environment(args.config.clone());
    if let Some(note) = note {
        eprintln!("horon-tui: {note}");
    }
    // A launch flag outranks every file, so it rides with the reloader and is
    // reapplied after each resolve instead of being written anywhere.
    timezone::init_os_detector();
    let mut overrides = settings::motion::launch_overrides(args.motion, args.spinner_interval, args.max_fps);
    if args.no_title {
        overrides.push(("title.enabled", settings::SettingValue::Bool(false)));
    }
    if let Some(language) = args.language {
        overrides.push(("language", settings::SettingValue::Str(language.as_str().to_string())));
    }
    if let Some(tz) = args.timezone {
        overrides.push(("timezone", settings::SettingValue::Str(tz.as_str().to_string())));
    }
    let mut reloader = settings::Reloader::with_overrides(sources, std::time::Duration::from_secs(1), overrides);
    timezone::sync_from_settings(reloader.settings());
    for warning in reloader.warnings() {
        eprintln!("horon-tui: settings: {warning}");
    }
    let mut keys = keys::Loader::new();
    for warning in keys.warnings() {
        eprintln!("horon-tui: keys: {warning}");
    }
    {
        use std::io::IsTerminal as _;
        if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
            eprintln!("horon-tui: cannot open a terminal: stdin and stdout must be terminals");
            return 1;
        }
    }
    let working_dir = args.cwd.as_ref().map(|dir| dir.display().to_string());
    let launch_dir = path_completion::launch_directory(args.cwd);
    match sdk_bridge::connect(
        connect_options(args.socket),
        args.session.as_deref(),
        working_dir.as_deref(),
    ) {
        Ok(runtime) => {
            // The session's extra roots are sent before the goal so a goal's
            // first turn already sees them in its session context.
            for directory in &args.add_dirs {
                if let Err(error) = runtime.commands.send(Command::Runtime {
                    command: horon_agent_sdk::RuntimeCommand::Dirs,
                    arguments: vec!["add".to_string(), directory.display().to_string()],
                }) {
                    show_failure(&format!(
                        "could not add workspace directory {}: {error}",
                        directory.display()
                    ));
                    return 1;
                }
            }
            if let Some((title, budget)) = args.goal.zip(args.goal_budget)
                && let Err(error) = runtime.commands.send(Command::Runtime {
                    command: horon_agent_sdk::RuntimeCommand::Goal,
                    arguments: vec![budget.to_string(), title],
                })
            {
                show_failure(&format!("could not queue the startup goal: {error}"));
                return 1;
            }
            if args.plan
                && let Err(error) = runtime.commands.send(Command::Runtime {
                    command: horon_agent_sdk::RuntimeCommand::Plan,
                    arguments: vec!["on".into()],
                })
            {
                show_failure(&format!("could not queue plan mode: {error}"));
                return 1;
            }
            if let Some(language) = args.language
                && let Err(error) = runtime.commands.send(Command::Runtime {
                    command: horon_agent_sdk::RuntimeCommand::Language,
                    arguments: vec!["session".into(), language.as_str().to_string()],
                })
            {
                show_failure(&format!("could not queue language override: {error}"));
                return 1;
            }
            if let Some(tz) = args.timezone
                && let Err(error) = runtime.commands.send(Command::Runtime {
                    command: horon_agent_sdk::RuntimeCommand::Timezone,
                    arguments: vec!["session".into(), tz.as_str().into()],
                })
            {
                show_failure(&format!("could not apply launch timezone: {error}"));
                return 1;
            }
            run_interactive(
                runtime,
                &mut reloader,
                &mut keys,
                launch_dir,
                Launch {
                    hide_thinking: args.hide_thinking,
                    pick_session: args.resume,
                },
            )
        }
        Err(message) => {
            // A failed connection is an ordinary state, not a crash: draw the
            // banner if a terminal is available, always leave the sentence on
            // stderr, and exit non-zero so a script can see the failure.
            show_failure(&message);
            1
        }
    }
}

/// What a launch flag asks the first screen to do.
struct Launch {
    /// `--hide-thinking`: start with the model's reasoning hidden.
    hide_thinking: bool,
    /// `--resume`: open the list of this directory's main sessions.
    pick_session: bool,
}

/// Drive the real terminal until the user leaves.
///
/// `launch_dir` is the directory the session was asked for, used only when the
/// daemon's answer names none, so `--cwd` and the session keep one workspace.
fn run_interactive(
    runtime: Runtime,
    reloader: &mut settings::Reloader,
    keys: &mut keys::Loader,
    launch_dir: Option<std::path::PathBuf>,
    launch: Launch,
) -> i32 {
    let mut themes = ThemeLoader::new();
    let workspace = runtime.workspace.clone();
    // The endpoint names the list of pins this client reads and writes: two
    // daemons can issue the same session id, so the file keeps them apart.
    let pin_scope = runtime.scope.clone();
    // Read before the events travel with the app: the flag decides whether a
    // keystroke may read this machine's disk for the session.
    let local = runtime.local;
    let mut app = App::new(runtime.description.clone(), runtime.events);
    app.detected_language = horon_agent_sdk::api::detect_system_language();
    // Notes live in a file this client owns, read here so a replay's notes are
    // on screen with the conversation they describe and never on a path a test
    // or an embedded `App` writes to.
    app.notes = notes::NoteStore::owned();
    app.load_notes();
    app.pins.store = session_pins::PinStore::owned(pin_scope);
    app.load_pins();
    // The alternate screen hides stderr, so also show warnings in the transcript.
    for warning in reloader.warnings() {
        app.warn(format!("settings: {warning}"));
    }
    for warning in keys.warnings() {
        app.warn(format!("keys: {warning}"));
    }
    app.bindings = keys.bindings().clone();
    apply_settings(&mut app, reloader.settings(), &mut themes);
    // The flag is a session choice, applied after the settings because it
    // outranks them: `apply_settings` hands the transcript the setting, and
    // this then overrides what that setting resolved to.
    if launch.hide_thinking {
        app.transcript.set_show_reasoning(false);
        // The notice names the key in force, not the shipped default: a
        // rebound `app.toggle_thinking` has to be the key it tells the user to
        // press.
        let shows = match app.bindings.first_key(keys::ids::APP_TOGGLE_THINKING) {
            Some(key) => format!("{key} shows it for this session"),
            None => "no key is bound to show it; /help lists the keys in force".to_string(),
        };
        app.transcript
            .push_notice(format!("reasoning hidden by --hide-thinking; {shows}"));
    }
    if let Some(profile) = std::env::var_os("HORON_PROFILE").filter(|name| !name.is_empty()) {
        app.transcript
            .push_notice(format!("profile: {}", profile.to_string_lossy()));
    }
    // The session's own directory names the workspace: `--cwd` is what the
    // create was asked for, and a resumed session reports the directory it
    // already has. A daemon that names none still gets the launch directory on
    // screen, but path completion stays off, because where the session works
    // is then only a guess.
    app.workspace_known = workspace.is_some();
    app.cwd = workspace.or_else(|| launch_dir.map(|dir| dir.display().to_string()));
    if app.cwd.is_none() {
        match std::env::current_dir() {
            Ok(directory) => app.cwd = Some(directory.display().to_string()),
            Err(error) => app.warn(format!("cannot read the working directory: {error}")),
        }
    }
    app.workspace_is_local = local;
    app.reload_commands();
    // `--resume` (bare `horon --resume` on a terminal) opens the list `/resume`
    // shows, for the directory the client works in. The session the connect
    // created stays unstored until it holds a message, so picking another one
    // leaves nothing behind.
    if launch.pick_session
        && let Some(action) = app.change_session("resume", "Resume session", "")
    {
        loop_io::dispatch(&mut app, &runtime.commands, action);
    }
    // `try_init` installs the restoring panic hook itself, so a panic inside
    // the alternate screen still leaves the terminal usable.
    let mut terminal = match ratatui::try_init() {
        Ok(terminal) => terminal,
        Err(error) => {
            ratatui::restore();
            eprintln!("horon-tui: cannot open a terminal: {error}");
            return 1;
        }
    };
    // The restore hook knows nothing about the paste mode, the mouse mode or the
    // window title, so it is chained behind hooks that undo those: a panic must
    // not leave a mode on, or the window named after a session that is gone, for
    // the next program in this terminal.
    paste::guard_panics();
    keyboard::guard_panics();
    scroll::guard_panics();
    progress::guard_panics();
    // A terminal that refuses the mode is not a reason to stop: a paste then
    // arrives as ordinary keystrokes, which the editor already handles.
    if let Err(error) = paste::enable() {
        app.warn(format!("paste: {error}"));
    }
    // Pushed inside the alternate screen, which keeps its own flag stack, so the
    // pop on the way out lands on the stack this push went to. A terminal that
    // refuses keeps its plain keys, where `alt+enter` still starts a new line.
    if let Err(error) = keyboard::enable() {
        app.warn(format!("keyboard: {error}"));
    }
    let title_enabled = reloader.settings().boolean("title.enabled").unwrap_or(true);
    if title_enabled && local {
        app.herdr = herdr_plugin::Plugin::start(runtime.commands.clone(), &runtime.session_id, app.cwd.as_deref());
    }
    let mut title = title::WindowTitle::stdout(title_enabled);
    // Decided once: the terminal's answer about its own title handling does not
    // change while the client runs, and a terminal that has none is left as it
    // was before `title.state` existed.
    let state_supported = title.state_supported();
    if state_supported {
        title::guard_panics();
    }
    if title.enabled()
        && let Err(error) = title.start(&window::label(&app, state_supported))
    {
        app.warn(format!("title: {error}"));
    }
    // Writes nothing until a different state reaches the terminal.
    let mut signals = progress::Signals::stdout(|message| app.warn(message));
    // Installed once the modes it restores are on: a signal before this point
    // had nothing to undo. A refusal is reported and the client keeps running.
    if let Err(error) = terminal::guard_signals(state_supported) {
        app.warn(format!("signals: {error}"));
    }
    let (code, failure) = event_loop(
        &mut terminal,
        &mut app,
        Channels {
            title: &mut title,
            signals: &mut signals,
        },
        &runtime.commands,
        reloader,
        &mut themes,
        keys,
    );
    // The tab indicator and the status record come down before the alternate screen, from the
    // writer that knows what it put on the wire; the panic and signal paths go through
    // `terminal::restore`, which has no writer left.
    let signals_error = signals.clear().err();
    // The same sequence the signal path runs: see `terminal::restore`.
    terminal::restore(state_supported);
    if let Some(message) = failure {
        eprintln!("horon-tui: {message}");
    }
    if let Some(error) = signals_error {
        eprintln!("horon-tui: terminal signals: {error}");
    }
    // Back on the shell's own screen: leave the command that reopens this
    // session, as the last thing the client prints.
    if let Some(hint) = app.resume_lines(
        std::io::IsTerminal::is_terminal(&std::io::stdout())
            && resume_hint::color_allowed(std::env::var_os("NO_COLOR").as_deref()),
    ) {
        print!("{hint}");
        _ = std::io::Write::flush(&mut std::io::stdout());
    }
    code
}

/// Apply a resolved settings snapshot to the app and the theme loader.
///
/// Startup, a file change, and a save from the settings screen all end here, so
/// a value reaches the renderer by one path and a warning is reported once.
pub(crate) fn apply_settings(app: &mut App, settings: &settings::Settings, themes: &mut ThemeLoader) {
    for warning in themes.apply(settings) {
        app.warn(format!("theme: {warning}"));
    }
    let (layout, layout_warnings) = statusline::Layout::from_settings(settings);
    app.statusline = layout;
    for warning in layout_warnings {
        app.warn(format!("statusline: {warning}"));
    }
    timezone::sync_from_settings(settings);
    app.refresh_settings(settings);
    apply_theme_display(app, settings, themes);
}

/// Apply the loaded theme and glyphs to the renderer.
fn apply_theme_display(app: &mut App, settings: &settings::Settings, themes: &ThemeLoader) {
    // Apply the palette to a copy so reloading can restore the theme exactly.
    app.theme = changes::apply(themes.theme(), ChangePalette::from_settings(settings));
    app.symbols = *themes.symbols();
    let mut status_symbols = app.symbols;
    statusline::apply_appearance(settings, &mut app.theme, &mut status_symbols);
    app.status_separator = Some(status_symbols.separator);
}

/// Apply or undo a display-only preview from the settings screen.
///
/// Previewing never writes a settings file: a pick-list move recolours the
/// screen only, and `esc` or closing the screen restores the saved value.
pub(crate) fn flush_setting_preview(app: &mut App, reloader: &settings::Reloader, themes: &mut ThemeLoader) {
    let Some(preview) = app.take_setting_preview() else {
        return;
    };
    match preview {
        crate::app::PreviewChange::Apply(change) => {
            if change.id != "theme" {
                return;
            }
            let crate::settings::SettingValue::Str(name) = &change.value else {
                return;
            };
            let settings = reloader.settings();
            let preset = match settings.provenance("symbols") {
                Some(settings::Provenance::Default) | None => None,
                Some(_) => settings.text("symbols").and_then(crate::theme::SymbolPreset::parse),
            };
            let warnings = themes.apply_choice(name, preset);
            apply_theme_display(app, reloader.settings(), themes);
            app.set_previewing(true);
            if warnings.is_empty() {
                if let Some(overlay) = app.overlay.as_mut() {
                    overlay.clear_notice();
                }
            } else {
                let text = format!("theme: {}", warnings.join("; "));
                if let Some(overlay) = app.overlay.as_mut() {
                    overlay.notice(text);
                } else {
                    app.warn(text);
                }
            }
        }
        crate::app::PreviewChange::Restore => {
            apply_settings(app, reloader.settings(), themes);
            app.set_previewing(false);
        }
    }
}

/// Write the change the settings screen confirmed, then re-apply it.
///
/// A rejected save changes nothing in memory: the banner names the file and the
/// error, and the screen keeps showing the value that is still in force.
pub(crate) fn flush_setting_change(app: &mut App, reloader: &mut settings::Reloader, themes: &mut ThemeLoader) {
    let Some(change) = app.take_setting_change() else {
        return;
    };
    match reloader.save_global(change.id, &change.value) {
        Ok(warnings) => {
            for warning in warnings {
                app.warn(format!("settings: {warning}"));
            }
            app.banner = None;
            let settings = reloader.settings().clone();
            apply_settings(app, &settings, themes);
            app.set_previewing(false);
            let path = reloader.sources().global.display().to_string();
            let notice = i18n::ui(app.language, i18n::UiKey::SettingsSavedNotice)
                .replace("{id}", change.id)
                .replace("{path}", &path);
            app.transcript.push_notice(notice);
        }
        Err(error) => {
            let path = reloader.sources().global.display().to_string();
            let notice = i18n::ui(app.language, i18n::UiKey::SettingsSaveErrorNotice)
                .replace("{id}", change.id)
                .replace("{path}", &path)
                .replace("{error}", &error);
            app.banner = Some(notice);
            let current = reloader.settings().clone();
            apply_settings(app, &current, themes);
            app.set_previewing(false);
        }
    }
}

/// The main loop: drain SDK events, redraw, then read at most one keystroke.
///
/// A failure that ends the loop is returned instead of printed: the alternate
/// screen and raw mode are still on here, so a line written to stderr now would
/// be wiped by the restore. The caller restores first and prints afterwards.
fn event_loop<B>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    channels: Channels<'_>,
    commands: &std::sync::mpsc::Sender<Command>,
    reloader: &mut settings::Reloader,
    themes: &mut ThemeLoader,
    keys: &mut keys::Loader,
) -> (i32, Option<String>)
where
    B: Backend,
    B::Error: std::fmt::Display,
{
    let mut failure = None;
    let mut mouse_captured = false;
    let mut frames = loop_io::Frames::new(app.motion, std::time::Instant::now());
    // Redraw the idle clock only when the status line displays it and its minute changes.
    let mut clock = app
        .statusline
        .shows(statusline::SegmentId::Time)
        .then(statusline::local_minute);
    // Whether the terminal keeps a title worth adding the state to; asked once,
    // because the answer is the terminal's and does not change while it runs.
    let state_supported = channels.title.state_supported();
    // The state the window title already carries: `title.start` wrote it, and
    // the first frame must not write it again.
    let mut shown_state = window::state(app, state_supported);
    loop {
        let mut changed = match loop_io::drain_events(app) {
            loop_io::Redraw::Immediate => true,
            loop_io::Redraw::None => false,
            loop_io::Redraw::Stream => {
                frames.request_stream();
                false
            }
        };
        // A local command runs on a worker thread; its result joins the same
        // redraw decision as an event from the bridge.
        changed |= crate::commands::shell::drain(app);
        changed |= crate::commands::update::drain(app);
        changed |= app.tick_voice();
        changed |= app.tick_live_voice();
        if !app.running {
            break;
        }
        // What the loop owes the harness now: a queued message, a pending model
        // cycle and the status line's resource reading (`loop_io::dispatch_owed`).
        changed |= loop_io::dispatch_owed(app, commands);
        // Only changed signals reach the terminal.
        let signal = app.terminal_signal();
        if let Err(error) = channels.signals.sync(signal, app.terminal_signals) {
            app.warn(format!("terminal signals: {error}"));
            changed = true;
        }
        // Titles can change on either a daemon event or local input.
        let state = window::state(app, state_supported);
        if channels.title.enabled() && (changed || state != shown_state) {
            shown_state = state;
            let label = window::label(app, state_supported);
            if let Err(error) = channels.title.show(&label) {
                app.warn(format!("title: {error}"));
                changed = true;
            }
        }
        // Reloaders check for changes once per second.
        if let Some(reload) = reloader.tick() {
            for warning in reload.warnings {
                app.warn(format!("settings: {warning}"));
            }
            apply_settings(app, &reload.settings, themes);
            changed = true;
        }
        let theme_warnings = themes.tick();
        if !theme_warnings.is_empty() {
            for warning in theme_warnings {
                app.warn(format!("theme: {warning}"));
            }
            apply_settings(app, reloader.settings(), themes);
            changed = true;
        }
        if let Some(reload) = keys.tick() {
            for warning in reload.warnings {
                app.warn(format!("keys: {warning}"));
            }
            app.bindings = reload.bindings;
            changed = true;
        }
        // Reread command files only when their stamps change.
        changed |= app.tick_commands();
        changed |= app.tick_replay();
        if loop_io::sync_mouse_capture(app, &mut mouse_captured) {
            changed = true;
        }
        // The one place a copy reaches standard output: the app decided what it
        // carries, and the terminal is asked here, after the frame is measured and before it is drawn.
        changed |= loop_io::flush_copy(app, &mut std::io::stdout().lock(), clipboard::environment());
        let minute = app
            .statusline
            .shows(statusline::SegmentId::Time)
            .then(statusline::local_minute);
        if minute != clock {
            clock = minute;
            changed = true;
        }
        // The frame this pass owes: one for a screen that changed, one the
        // spinner scheduler says is due, and the first after the loop starts.
        // An idle screen reaches none of those and is left untouched.
        if let Err(message) = loop_io::draw_due(terminal, app, &mut frames, changed) {
            failure = Some(message);
            break;
        }
        // The header has been drawn, so the command may start: after the frame,
        // not inside the key handler, so the target shows before any output.
        crate::commands::shell::start_pending();
        match crossterm::event::poll(loop_io::POLL) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(error) => {
                failure = Some(format!("cannot read the keyboard: {error}"));
                app.running = false;
                app.exit_code = 1;
                break;
            }
        }
        match crossterm::event::read() {
            // Do not coalesce a resize with the next key: the old frame may have been readable.
            Ok(crossterm::event::Event::Resize(_, _)) => app.input_blocked = true,
            Ok(crossterm::event::Event::Key(key)) => {
                // Windows key releases must not submit another message.
                if key.is_release() {
                    continue;
                }
                if let Some(action) = app.on_key(key) {
                    // Editor actions borrow the terminal owned by this loop.
                    let error = match action {
                        crate::app::Action::EditDraft => {
                            loop_io::hand_over_draft(terminal, app, channels.title, &mut mouse_captured)
                        }
                        crate::app::Action::OpenArtifact(path) => {
                            loop_io::hand_over_artifact(terminal, app, channels.title, &mut mouse_captured, &path)
                        }
                        action => {
                            loop_io::dispatch(app, commands, action);
                            None
                        }
                    };
                    if let Some(message) = error {
                        failure = Some(message);
                        app.running = false;
                        app.exit_code = 1;
                        break;
                    }
                }
                flush_setting_change(app, reloader, themes);
                flush_setting_preview(app, reloader, themes);
            }
            // One paste is one edit of the draft and never a submission: a
            // pasted newline must not send a message the user is still writing.
            Ok(crossterm::event::Event::Paste(text)) => {
                app.on_paste(&text);
                flush_setting_change(app, reloader, themes);
                flush_setting_preview(app, reloader, themes);
            }
            // The wheel and a click in the draft are acted on, and only while
            // the setting holds the capture that makes the terminal report
            // them at all.
            Ok(crossterm::event::Event::Mouse(mouse)) => app.on_mouse(mouse),
            Ok(_) => {}
            Err(error) => {
                failure = Some(format!("cannot read the keyboard: {error}"));
                app.running = false;
                app.exit_code = 1;
            }
        }
        // Asked for after the event was acted on, so one keystroke costs one
        // frame rather than one per pass.
        frames.request();
    }
    (if failure.is_some() { 1 } else { app.exit_code }, failure)
}

/// Render one frame.
///
/// A pending repaint request is answered first: `clear` erases the screen and
/// resets the frame Ratatui keeps, so the draw below writes every cell instead
/// of only the rows that differ. That is what recovers a screen something else
/// has overwritten, and it is the whole of what the repaint key does.
pub fn draw<B>(terminal: &mut Terminal<B>, app: &mut App) -> Result<(), B::Error>
where
    B: Backend,
{
    if app.take_repaint_request() {
        terminal.clear()?;
    }
    terminal.draw(|frame| render(frame, app)).map(|_| ())
}

/// Rows the conversation keeps when a tall draft asks for more.
const MIN_TRANSCRIPT_ROWS: u16 = 3;

/// Rows the input pane grows to before the draft scrolls inside it.
const MAX_INPUT_ROWS: u16 = 8;

fn render(frame: &mut ratatui::Frame<'_>, app: &mut App) {
    const MIN_WIDTH: u16 = 20;
    const MIN_HEIGHT: u16 = 6;
    app.input_blocked = frame.area().width < MIN_WIDTH || frame.area().height < MIN_HEIGHT;
    if app.input_blocked {
        frame.render_widget(
            Paragraph::new(i18n::ui(app.language, i18n::UiKey::TerminalTooSmall)),
            frame.area(),
        );
        return;
    }
    // The popup and the local suggestion are read from the draft on screen,
    // before anything borrows the app to draw.
    app.sync_slash();
    app.sync_suggestions();
    let theme: &Theme = &app.theme;
    let symbols = app.symbols;
    let prompt_rows = dock::prompt_rows(app, frame.area().width);
    // The popup lists the same commands the hint names, with their
    // descriptions, so the hint is only the fallback for a popup `esc` closed.
    let popup = app.slash.is_open().then(|| app.slash.len());
    let hint = if popup.is_some() {
        None
    } else {
        app.live_voice_hint()
            .or_else(|| app.voice_hint())
            .or_else(|| app.completion_hint())
    };
    // The input pane grows with the draft, but never past a cap and never at
    // the transcript's expense: three rows of conversation stay readable on a
    // short terminal, and a taller draft scrolls inside its own pane.
    let marker_width = symbols.prompt_marker_width();
    // Every row spends the marker and the gap after it. An attachment chip and
    // a skill block are drawn inside the text, where each sits; the band of
    // attachment cards sits above the status line while the draft holds one.
    let lead_width = marker_width.saturating_add(1);
    let text_width = frame.area().width.saturating_sub(lead_width);
    let panel_rows = app.attachments.band_rows(app.input.numbers(), frame.area().width);
    // Messages steered into the running turn wait in the dock beside the
    // follow-ups, labelled apart, until the turn reads them.
    let steering: Vec<app::Message> = app.steering_messages().into_iter().cloned().collect();
    let queue_rows = dock::queue_rows(steering.len() + app.queue.len());
    // The popup takes its rows from the transcript, so it is held to what is
    // left once the conversation keeps its minimum: on a terminal too short for
    // both, the conversation wins and the popup shows fewer commands.
    let base_reserved = u16::from(app.banner.is_some())
        .saturating_add(u16::try_from(prompt_rows.len()).unwrap_or(u16::MAX))
        .saturating_add(u16::from(hint.is_some()))
        .saturating_add(panel_rows)
        .saturating_add(queue_rows)
        .saturating_add(1);
    let fixed = base_reserved.saturating_add(MIN_TRANSCRIPT_ROWS);
    // Never let layout constraints clip the action or its permission scope.
    if let Some(prompts::Prompt::Approval(approval)) = &app.prompt
        && fixed >= frame.area().height
    {
        // A pending event names only the tool. Without a matching argument line,
        // hiding the transcript would hide the command the user is approving.
        if prompt_rows.len() > usize::from(frame.area().height)
            || app
                .transcript
                .argument_summary_for_request(&approval.request_id)
                .is_none()
        {
            app.input_blocked = true;
            frame.render_widget(
                Paragraph::new(i18n::ui(app.language, i18n::UiKey::ApprovalPausedEnlarge)),
                frame.area(),
            );
        } else {
            frame.render_widget(Paragraph::new(prompt_rows), frame.area());
        }
        return;
    }
    let popup_rows = match popup {
        Some(len) => (u16::try_from(len.min(crate::help::POPUP_ROWS)).unwrap_or(1))
            .min(frame.area().height.saturating_sub(fixed)),
        None => 0,
    };
    let available = frame
        .area()
        .height
        .saturating_sub(fixed.saturating_add(popup_rows).saturating_add(1));
    let subagent_rows = app.subagents.height(available);
    let todo_rows = app.todos.height(available.saturating_sub(subagent_rows));
    let reserved = base_reserved
        .saturating_add(popup_rows)
        .saturating_add(subagent_rows)
        .saturating_add(todo_rows);
    let input_rows = frame
        .area()
        .height
        .saturating_sub(reserved.saturating_add(MIN_TRANSCRIPT_ROWS))
        .clamp(1, MAX_INPUT_ROWS);
    let view = app.input.view(text_width, input_rows);
    let mut constraints = [Constraint::Length(0); 11];
    let mut len = 0usize;
    for (present, constraint) in [
        (app.banner.is_some(), Constraint::Length(1)),
        (true, Constraint::Min(MIN_TRANSCRIPT_ROWS)),
        (subagent_rows > 0, Constraint::Length(subagent_rows)),
        (todo_rows > 0, Constraint::Length(todo_rows)),
        (!prompt_rows.is_empty(), Constraint::Length(prompt_rows.len() as u16)),
        (panel_rows > 0, Constraint::Length(panel_rows)),
        (queue_rows > 0, Constraint::Length(queue_rows)),
        (true, Constraint::Length(1)),
        (popup_rows > 0, Constraint::Length(popup_rows)),
        (true, Constraint::Length(u16::try_from(view.rows.len()).unwrap_or(1))),
        (hint.is_some(), Constraint::Length(1)),
    ] {
        if present {
            constraints[len] = constraint;
            len += 1;
        }
    }
    let areas = Layout::vertical(&constraints[..len]).split(frame.area());
    let mut index = 0;
    if let Some(banner) = app.banner.as_deref() {
        let style = Style::default().fg(theme.core.error).add_modifier(Modifier::REVERSED);
        frame.render_widget(
            Paragraph::new(Line::from(vec![Span::raw("! "), Span::raw(banner)])).style(style),
            areas[index],
        );
        index += 1;
    }

    let transcript_area: Rect = areas[index];
    app.viewport_height = Some(transcript_area.height);
    // The rightmost column is the scrollbar's, so the conversation wraps one
    // column narrower and never runs under it.
    let content_width = transcript_area.width.saturating_sub(1).max(1);
    let pane = transcript_pane(app, content_width, transcript_area.height);
    app.pane.top = transcript_area.y;
    // The pane measured through a mutable borrow; the theme is read again below.
    let theme: &Theme = &app.theme;
    let rows_height = transcript_area
        .height
        .saturating_sub(u16::from(pane.indicator.is_some()));
    let rows_area = Rect {
        height: rows_height,
        width: content_width,
        ..transcript_area
    };
    frame.render_widget(Paragraph::new(pane.rows), rows_area);
    dock::draw_scrollbar(frame.buffer_mut(), transcript_area, rows_height, app);
    if let Some(indicator) = pane.indicator {
        let indicator_area = Rect {
            y: transcript_area.y.saturating_add(rows_height),
            height: transcript_area.height.saturating_sub(rows_height),
            ..transcript_area
        };
        frame.render_widget(Paragraph::new(indicator), indicator_area);
    }
    index += 1;

    if app
        .subagents
        .draw_in(frame, areas[index], subagent_rows, theme, symbols, app.language)
    {
        index += 1;
    }

    if todo_rows > 0 {
        let lines: Vec<_> = app.todos.lines_in(todo_rows, theme, app.language).collect();
        frame.render_widget(Paragraph::new(lines), areas[index]);
        index += 1;
    }

    if !prompt_rows.is_empty() {
        frame.render_widget(Paragraph::new(prompt_rows), areas[index]);
        index += 1;
    }

    if panel_rows > 0 {
        frame.render_widget(
            Paragraph::new(app.attachments.band_lines(app.input.numbers(), areas[index].width)),
            areas[index],
        );
        index += 1;
    }

    if queue_rows > 0 {
        let steering: Vec<&app::Message> = steering.iter().collect();
        let lines = dock::queue_lines_in(&steering, &app.queue, usize::from(queue_rows), theme, app.language);
        frame.render_widget(Paragraph::new(lines), areas[index]);
        index += 1;
    }

    let status_area = areas[index];
    frame.render_widget(status_widget(app, status_area.width), status_area);
    index += 1;

    // Above the input and below the status line: the commands are read next to
    // the draft they complete, and the decision line keeps its own row.
    if popup_rows > 0 {
        let popup_area = areas[index];
        let (first, count, overflow) =
            crate::help::popup_window(app.slash.len(), app.slash.selected(), usize::from(popup_rows));
        let mut lines = crate::help::popup_lines(
            app.slash.matches(),
            app.slash.selected(),
            first,
            count,
            usize::from(popup_area.width),
            crate::help::Look {
                needle: app.slash.needle().unwrap_or(""),
                symbols,
            },
            theme,
        );
        // A list longer than the popup says how much of it is out of view.
        if overflow {
            lines.push(crate::help::overflow_line(
                first,
                count,
                app.slash.len(),
                app.slash.selected(),
                usize::from(popup_area.width),
                symbols,
                theme,
            ));
        }
        frame.render_widget(Paragraph::new(lines), popup_area);
        index += 1;
    }

    let input_area = areas[index];
    // The mouse click is read against the same cells the frame used, so the
    // pane's position and the character each row starts at are recorded once
    // the layout is final. An edit drops them; the next frame records them
    // again.
    app.input.note_view(
        crate::input::Placement {
            x: input_area.x,
            y: input_area.y,
            lead: lead_width,
        },
        &view,
    );
    // One row per visible line of the draft, each attachment chip and skill
    // block where it sits. The ghost suffix was checked against the exact
    // draft before this frame, so what is drawn is a suffix of the text
    // already on screen.
    app.skill_blocks.refresh(&app.input, &app.commands, &view);
    let marker = dock::prompt_marker(symbols.prompt_marker);
    let look = dock::DraftLook {
        marker: &marker,
        lead: lead_width,
        text_width,
        numbers: app.input.numbers(),
        ghost: app.ghost_suffix(),
        skills: app.skill_blocks.ranges(),
    };
    frame.render_widget(Paragraph::new(dock::draft_lines(&view, &look, theme)), input_area);
    if let Some(hint) = hint {
        index += 1;
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(hint, Style::default().fg(theme.core.muted)))),
            areas[index],
        );
    }
    // A side question or a report panel covers the conversation and takes every key.
    if let Some(side) = app.side.as_mut() {
        overlays::side::draw(frame, transcript_area, side, theme, symbols);
        return;
    }
    if let Some(info) = app.info.as_mut() {
        return overlays::info::draw(frame, transcript_area, info, theme);
    }
    // The settings screen covers the conversation rather than the input, so
    // closing it reveals the transcript unchanged and the message being typed
    // stays visible under it; a picker covers the same area and sits above it.
    if let Some(picker) = app.picker.as_mut() {
        overlays::picker::draw(frame, transcript_area, picker, theme, symbols);
        return;
    }
    match app.overlay.as_ref() {
        Some(overlay) => {
            if let Some((x, y)) = overlays::settings::draw(frame, transcript_area, overlay, theme, symbols) {
                frame.set_cursor_position((x, y));
            }
        }
        None => {
            let mut cursor_x = input_area.x.saturating_add(lead_width).saturating_add(view.cursor_cell);
            if input_area.width > 0 {
                // The caret never paints past the pane, and the terminal cannot
                // place it at the cell after the last column.
                cursor_x = cursor_x.min(input_area.right().saturating_sub(1));
            }
            let cursor_y = input_area
                .y
                .saturating_add(u16::try_from(view.cursor_row).unwrap_or(0))
                .min(input_area.bottom().saturating_sub(1));
            frame.set_cursor_position((cursor_x, cursor_y));
        }
    }
    crate::selection::paint(frame, app);
}

/// The bottom line: the segments the status-line layout names, joined by the
/// separator in force, on the theme's background unless `statusline.background`
/// leaves the terminal's own showing.
fn status_widget(app: &App, width: u16) -> Paragraph<'static> {
    let layout = &app.statusline;
    let mut data = app.status_data();
    if layout.shows(statusline::SegmentId::Time) {
        data.now = Some(statusline::local_now());
    }
    if layout.shows(statusline::SegmentId::Elapsed) {
        data.elapsed_ms = app.transcript.turn_elapsed_ms();
    }
    let branch = layout
        .shows(statusline::SegmentId::Branch)
        .then(|| statusline::git_branch(app.cwd.as_deref()))
        .flatten();
    data.branch = branch.as_deref();
    let mut symbols = app.symbols;
    symbols.separator = app.status_separator.unwrap_or(symbols.separator);
    let line = statusline::render(&data, layout, &app.theme, symbols, width);
    Paragraph::new(line).style(Style::default().bg(app.theme.status.status_bg))
}

#[cfg(test)]
#[path = "picker_app_tests.rs"]
mod picker_app_tests;

#[cfg(test)]
#[path = "app/side_tests.rs"]
mod side_app_tests;

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
