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
mod columns;
pub mod commands;
pub mod context;
mod dock;
mod edit_preview;
mod editor;
mod file_watch;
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
mod layout;
mod links;
mod look;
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
mod render_cache;
pub mod report;
mod report_subagents;
mod resources;
mod resume_hint;
mod row_paint;
pub mod scroll;
pub mod sdk_bridge;
mod selection;
mod session_pins;
pub mod settings;
mod shell_highlight;
pub mod statusline;
mod subagent;
mod suggestions;
mod syntax;
mod terminal;
mod terminal_input;
pub mod theme;
pub mod timezone;
mod title;
pub mod todo_panel;
mod tool_expand;
pub mod tool_line;
pub mod transcript;
mod vim;
mod visual_blocks;
mod voice;
pub mod wake;
mod window;
mod work_notes;
mod wrap;

#[cfg(test)]
#[path = "attach_flow_tests.rs"]
mod attach_flow_tests;

#[cfg(test)]
#[path = "prompt_queue_tests.rs"]
mod prompt_queue_tests;

#[cfg(test)]
#[path = "scroll_tests.rs"]
mod scroll_tests;

#[cfg(test)]
#[path = "gallery_tests.rs"]
mod gallery_tests;

#[cfg(test)]
mod report_subagents_tests;
#[cfg(test)]
#[path = "report_tests.rs"]
mod report_tests;

#[cfg(test)]
#[path = "git_review_tests.rs"]
mod git_review_tests;

use crossterm::terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate};
use ratatui::Terminal;
use ratatui::backend::{Backend, CrosstermBackend};

use crate::app::{App, Opening};
use crate::progress::Channels;
use crate::sdk_bridge::{Command, Runtime};
use crate::terminal::show_failure;
use crate::theme::ThemeLoader;
use crate::theme::changes::{self, ChangePalette};
// The test modules reach this through `use super::*`; production code draws
// through `item_lines`, which takes the glyph set from the app itself.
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
        return gallery::run_with_options(scene, !args.no_title, args.language);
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
    let startup = args.startup_commands();
    let working_dir = args.cwd.as_ref().map(|dir| dir.display().to_string());
    let launch_dir = path_completion::launch_directory(args.cwd);
    let runtime = match sdk_bridge::connect(connect_options(args.socket), args.session, working_dir) {
        Ok(runtime) => runtime,
        Err(error) => {
            let lang_setting = match reloader
                .settings()
                .text("language")
                .map(horon_agent_tool_types::LanguageSetting::parse_strict)
            {
                Some(Ok(setting)) => setting,
                Some(Err(_)) | None => horon_agent_tool_types::LanguageSetting::Auto,
            };
            let detected = horon_agent_sdk::api::detect_system_language();
            show_failure(
                &format!("could not start the harness bridge thread: {error}"),
                lang_setting.resolve(detected),
            );
            return 1;
        }
    };
    for command in startup {
        if runtime.commands.send(command).is_err() {
            // The bridge ended already, and its last event says why.
            break;
        }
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

/// What a launch flag asks the first screen to do.
struct Launch {
    /// `--hide-thinking`: start with the model's reasoning hidden.
    hide_thinking: bool,
    /// `--resume`: open the list of this directory's main sessions.
    pick_session: bool,
}

/// Drive the real terminal until the user leaves.
///
/// `launch_dir` is the directory the session was asked for. It is on screen until
/// the daemon's answer names one, so `--cwd` and the session keep one workspace.
fn run_interactive(
    runtime: Runtime,
    reloader: &mut settings::Reloader,
    keys: &mut keys::Loader,
    launch_dir: Option<std::path::PathBuf>,
    launch: Launch,
) -> i32 {
    let mut themes = ThemeLoader::new();
    let mut app = App::new(String::new(), runtime.events);
    app.detected_language = horon_agent_sdk::api::detect_system_language();
    // Notes live in a file this client owns, read here so a replay's notes are
    // on screen with the conversation they describe and never on a path a test
    // or an embedded `App` writes to.
    app.notes = notes::NoteStore::owned();
    app.load_notes();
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
            Some(key) => {
                i18n::detail(app.language, i18n::DetailKey::HideThinkingKeyShows).replace("{key}", &key.to_string())
            }
            None => i18n::detail(app.language, i18n::DetailKey::HideThinkingUnbound).to_string(),
        };
        app.transcript
            .push_notice(i18n::detail(app.language, i18n::DetailKey::HideThinkingNotice).replace("{shows}", &shows));
    }
    if let Some(profile) = std::env::var_os("HORON_PROFILE").filter(|name| !name.is_empty()) {
        app.transcript
            .push_notice(format!("profile: {}", profile.to_string_lossy()));
    }
    app.cwd = launch_dir.map(|dir| dir.display().to_string());
    if app.cwd.is_none() {
        match std::env::current_dir() {
            Ok(directory) => app.cwd = Some(directory.display().to_string()),
            Err(error) => app.warn(format!("cannot read the working directory: {error}")),
        }
    }
    app.reload_commands();
    let title_enabled = reloader.settings().boolean("title.enabled").unwrap_or(true);
    app.open_connecting(Opening {
        pick_session: launch.pick_session,
        pins: session_pins::PinStore::owned,
        tab: title_enabled.then(|| runtime.commands.clone()),
    });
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
    vim::caret::guard_panics();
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
    let mut title = title::WindowTitle::stdout(title_enabled);
    title.set_ascii(app.symbols.separator.is_ascii());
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
    if let Some(message) = app.take_connect_failure() {
        // An ordinary state, not a crash: the banner is drawn once, and the
        // sentence stays on stderr with a code a script can see.
        show_failure(&message, app.language);
        return 1;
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
    // Bring a copy down to the colours this terminal shows, so reloading can
    // restore the theme exactly, then apply the change palette to that copy:
    // the accessible pair reads the depth to pick colours the terminal has.
    let depth = settings
        .text("appearance.colors")
        .and_then(crate::theme::ColorSetting::parse)
        .unwrap_or(crate::theme::ColorSetting::Auto)
        .resolve();
    app.theme = changes::apply(
        &crate::theme::depth::adapt(themes.theme(), depth),
        ChangePalette::from_settings(settings),
    );
    app.symbols = *themes.symbols();
    app.input.set_symbols(app.symbols);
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
/// With nothing to do it parks, and a key or a delivery from the bridge unparks
/// it (`terminal_input`, `wake`).
///
/// A failure that ends the loop is returned instead of printed: the alternate
/// screen and raw mode are still on here, so a line written to stderr now would
/// be wiped by the restore. The caller restores first and prints afterwards.
fn event_loop<W>(
    terminal: &mut Terminal<CrosstermBackend<W>>,
    app: &mut App,
    channels: Channels<'_>,
    commands: &wake::Waking<Command>,
    reloader: &mut settings::Reloader,
    themes: &mut ThemeLoader,
    keys: &mut keys::Loader,
) -> (i32, Option<String>)
where
    W: std::io::Write,
{
    let mut failure = None;
    let mut mouse_captured = false;
    let mut input = terminal_input::TerminalInput::new();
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
    let mut watched_cwd = app.cwd.clone();
    let mut watched_theme = themes.source_path().map(std::path::Path::to_path_buf);
    let watcher = file_watch::FileWatcher::start(watch_set(reloader, themes, keys, app));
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
            channels.title.set_ascii(app.symbols.separator.is_ascii());
            shown_state = state;
            let label = window::label(app, state_supported);
            if let Err(error) = channels.title.show(&label) {
                app.warn(format!("title: {error}"));
                changed = true;
            }
        }
        // Keep the OS file watcher synced with the active session cwd and
        // custom theme file; fall back to 1s polling when no OS watcher covers
        // the current watch set.
        if let Some(watcher) = watcher.as_ref()
            && (app.cwd != watched_cwd || themes.source_path() != watched_theme.as_deref())
        {
            watched_cwd = app.cwd.clone();
            watched_theme = themes.source_path().map(std::path::Path::to_path_buf);
            watcher.update(watch_set(reloader, themes, keys, app));
        }
        let polled_files = watcher.as_ref().is_none_or(|watcher| !watcher.is_active());
        if polled_files {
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
        } else if watcher.as_ref().is_some_and(file_watch::FileWatcher::take_dirty) {
            if let Some(reload) = reloader.check_now() {
                for warning in reload.warnings {
                    app.warn(format!("settings: {warning}"));
                }
                apply_settings(app, &reload.settings, themes);
                changed = true;
            }
            let theme_warnings = themes.check_now();
            if !theme_warnings.is_empty() {
                for warning in theme_warnings {
                    app.warn(format!("theme: {warning}"));
                }
                apply_settings(app, reloader.settings(), themes);
                changed = true;
            }
            if let Some(reload) = keys.check_now() {
                for warning in reload.warnings {
                    app.warn(format!("keys: {warning}"));
                }
                app.bindings = reload.bindings;
                changed = true;
            }
            changed |= app.check_commands_now();
            if let Some(watcher) = watcher.as_ref()
                && (app.cwd != watched_cwd || themes.source_path() != watched_theme.as_deref())
            {
                watched_cwd = app.cwd.clone();
                watched_theme = themes.source_path().map(std::path::Path::to_path_buf);
                watcher.update(watch_set(reloader, themes, keys, app));
            }
        }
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
        if let Err(message) = loop_io::draw_due(terminal, app, &mut frames, &mut input, changed) {
            failure = Some(message);
            break;
        }
        // The header has been drawn, so the command may start: after the frame,
        // not inside the key handler, so the target shows before any output.
        crate::commands::shell::start_pending();
        // What was typed before the connection stood comes before anything new.
        let event = match app.next_held() {
            Some(event) => Some(event),
            None => {
                let waiting = match input.waiting() {
                    Ok(false) => {
                        let now = std::time::Instant::now();
                        let polled_files = watcher.as_ref().is_none_or(|watcher| !watcher.is_active());
                        let mut timeout = frames.idle_rest(app.is_watching(), polled_files, now);
                        if app.statusline.shows(statusline::SegmentId::Time) {
                            let clock_wait = statusline::until_next_minute();
                            timeout = Some(timeout.map_or(clock_wait, |current| current.min(clock_wait)));
                        }
                        let resources_shown =
                            app.statusline.shows(statusline::SegmentId::Resources) && !app.disconnected;
                        if let Some(resource_wait) = app.resources.next_poll_in(
                            app.session_id.as_deref(),
                            resources_shown,
                            app.pending_turn,
                            now,
                        ) {
                            timeout = Some(timeout.map_or(resource_wait, |current| current.min(resource_wait)));
                        }
                        match timeout {
                            Some(duration) => std::thread::park_timeout(duration),
                            None => std::thread::park(),
                        }
                        input.waiting()
                    }
                    known => known,
                };
                match waiting {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(error) => {
                        failure = Some(format!("cannot read the keyboard: {error}"));
                        app.running = false;
                        app.exit_code = 1;
                        break;
                    }
                }
                input.take()
            }
        };
        // Windows key releases must not submit another message.
        if event.as_ref().is_some_and(|event| event.is_key_release()) {
            continue;
        }
        match event.and_then(|event| app.admit(event)) {
            // Do not coalesce a resize with the next key: the old frame may have been readable.
            Some(crossterm::event::Event::Resize(_, _)) => app.input_blocked = true,
            Some(crossterm::event::Event::Key(key)) => {
                if let Some(action) = app.on_key(key) {
                    // Editor actions borrow the terminal owned by this loop.
                    let error = match action {
                        crate::app::Action::EditDraft => {
                            loop_io::hand_over_draft(terminal, app, channels.title, &mut input, &mut mouse_captured)
                        }
                        crate::app::Action::OpenArtifact(path) => loop_io::hand_over_artifact(
                            terminal,
                            app,
                            channels.title,
                            &mut input,
                            &mut mouse_captured,
                            &path,
                        ),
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
            Some(crossterm::event::Event::Paste(text)) => {
                app.on_paste(&text);
                flush_setting_change(app, reloader, themes);
                flush_setting_preview(app, reloader, themes);
            }
            // The wheel and a click in the draft are acted on, and only while
            // the setting holds the capture that makes the terminal report
            // them at all.
            Some(crossterm::event::Event::Mouse(mouse)) => app.on_mouse(mouse),
            Some(_) | None => {}
        }
        // Asked for after the event was acted on, so one keystroke costs one
        // frame rather than one per pass.
        frames.request();
    }
    (if failure.is_some() { 1 } else { app.exit_code }, failure)
}

/// Assemble the settings, theme, keybinding, and command paths observed for
/// live reload.
fn watch_set(
    reloader: &settings::Reloader,
    themes: &ThemeLoader,
    keys: &keys::Loader,
    app: &App,
) -> file_watch::WatchSet {
    let sources = reloader.sources();
    let mut files = vec![sources.global.clone(), keys.path().to_path_buf()];
    if let Some(project) = sources.project.as_ref() {
        files.push(project.clone());
    }
    files.extend(sources.configs.iter().cloned());
    if let Some(theme_path) = themes.source_path() {
        files.push(theme_path.to_path_buf());
    }
    let mut dirs = vec![horon_agent_sdk::user_horon_agent_home().join("commands")];
    if let Some(cwd) = app.cwd.as_deref() {
        dirs.push(std::path::Path::new(cwd).join(".horon").join("commands"));
    }
    file_watch::WatchSet { files, dirs }
}

/// Render one frame.
///
/// A pending repaint request is answered first: a resize to the size it already
/// has erases the screen and resets the frame Ratatui keeps, so the draw below
/// writes every cell instead of only the rows that differ. That is what recovers
/// a screen something else has overwritten, and it is the whole of what the
/// repaint key does. `Terminal::clear` would also ask the terminal where its
/// cursor is, and that answer would go to `terminal_input`'s reader.
pub fn draw<B>(terminal: &mut Terminal<B>, app: &mut App) -> Result<(), B::Error>
where
    B: Backend,
{
    draw_with(terminal, app, |_| ())
}

/// [`draw`], with `finish` given the cells before they are compared with the
/// ones on screen.
fn draw_with<B>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    finish: impl FnOnce(&mut ratatui::buffer::Buffer),
) -> Result<(), B::Error>
where
    B: Backend,
{
    if app.take_repaint_request() {
        let area = terminal.get_frame().area();
        terminal.resize(area)?;
    }
    terminal
        .draw(|frame| {
            layout::render(frame, app);
            finish(frame.buffer_mut());
        })
        .map(|_| ())
}

/// [`draw`] on a terminal, as one synchronized update.
///
/// The frame is bracketed with the begin and end of synchronized output (mode
/// 2026), so a terminal that supports it shows the whole frame at once instead of
/// the half of it that arrived when it last painted. A terminal that does not
/// know the mode ignores both sequences. The end is written even when the frame
/// failed, so the terminal is never left holding its screen back.
pub fn draw_synchronized<W>(terminal: &mut Terminal<CrosstermBackend<W>>, app: &mut App) -> std::io::Result<()>
where
    W: std::io::Write,
{
    crossterm::queue!(terminal.backend_mut(), BeginSynchronizedUpdate)?;
    let drawn = draw_with(terminal, app, row_paint::settle_emoji)
        .and_then(|()| vim::caret::show(terminal.backend_mut(), app.vim.block_caret()));
    let ended = crossterm::execute!(terminal.backend_mut(), EndSynchronizedUpdate);
    drawn.and(ended)
}

#[cfg(test)]
#[path = "picker_app_tests.rs"]
mod picker_app_tests;

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
