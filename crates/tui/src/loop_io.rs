//! What the frame loop hands over between frames, and when the next frame is due.
//!
//! Deliveries from the bridge become app state, a keystroke's action goes out to
//! the bridge thread, and the terminal's mouse capture follows the setting that
//! asks for it. None of it draws, which is what keeps it out of the renderer and
//! testable on its own; the one exception is the frame the loop has already
//! decided is due, handed straight back to the client's `draw`.
//!
//! The last piece is [`Frames`]: the one thing that decides whether a frame is
//! due, so an idle screen stays untouched and a streaming one animates at the
//! cadence the motion settings allow.

use std::time::{Duration, Instant};

use horon_agent_sdk::api::ApiEvent;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::app::{Action, App};
use crate::clipboard::{self, Prepared};
use crate::scroll;
use crate::sdk_bridge::{Command, Incoming};
use crate::terminal_input::TerminalInput;
use crate::wake::Waking;

/// The longest the loop rests while something goes on that cannot end the rest.
///
/// Keys and the bridge end it themselves. The spinner, a drag held past the
/// edge and what [`App::is_watching`] names cannot.
const REST: Duration = Duration::from_millis(50);

/// The longest it rests while nothing does, for the files it checks once a second.
const STILL_REST: Duration = Duration::from_millis(500);

/// How long after a frame the screen counts as still.
const STILL_AFTER: Duration = Duration::from_millis(250);

/// The longest queued input may hold a frame back.
///
/// Input already sent is read before the frame it changes, so the ticks of one
/// wheel gesture move the view once by all of them, as a terminal's own
/// scrollback follows the hand, instead of drawing every tick and trailing
/// behind it. A frame still lands this often, so a steady stream of input
/// (a long paste, a trackpad's momentum) cannot starve the screen.
const CATCH_UP: Duration = Duration::from_millis(16);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Redraw {
    None,
    Stream,
    Immediate,
}

/// Apply buffered events, keeping text-only updates on the stream cadence.
pub(crate) fn drain_events(app: &mut App) -> Redraw {
    let mut changed = Redraw::None;
    loop {
        let delivery = match app.events.try_recv() {
            Ok(delivery) => delivery,
            Err(std::sync::mpsc::TryRecvError::Empty) => break,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                // The first reason wins: a sentence about an unreachable
                // daemon is more use than "the bridge stopped", and the banner
                // is what the user reads, so it must not change under them.
                app.disconnect("the harness bridge stopped");
                changed = Redraw::Immediate;
                break;
            }
        };
        let previously_changed = changed;
        changed = Redraw::Immediate;
        match delivery {
            Incoming::Connected(connection) => app.connected(*connection),
            Incoming::ConnectFailed(message) => {
                app.connect_failed(message);
                break;
            }
            Incoming::PromptAccepted { session_id, text } => {
                if let Some(plugin) = &app.herdr {
                    plugin.prompt(&session_id, text);
                }
                changed = previously_changed;
            }
            Incoming::Event(event) => {
                if let Some(plugin) = &mut app.herdr {
                    plugin.event(&event);
                }
                if let ApiEvent::SessionRenamed {
                    session_id,
                    display_title,
                    ..
                } = *event
                {
                    if app.session_id.as_deref() == Some(session_id.as_str()) {
                        app.session_title = Some(display_title);
                        app.transcript.push_notice(
                            crate::i18n::screen(app.language, crate::i18n::ScreenKey::NoticeSessionRenamed).to_owned(),
                        );
                    } else {
                        changed = previously_changed;
                    }
                    continue;
                }
                if matches!(&*event, ApiEvent::TextDelta { .. } | ApiEvent::ReasoningDelta { .. })
                    && previously_changed != Redraw::Immediate
                {
                    changed = Redraw::Stream;
                }
                app.note_work(&event);
                app.apply_event(&event);
            }
            Incoming::Notice(message) => app.warn(message),
            Incoming::SendFailed { text, message, lost } => app.send_failed(&text, &message, lost),
            Incoming::Info(message) => {
                app.transcript.push_notice(message);
                app.scroll.hold_newest();
            }
            Incoming::ModelSet { name, unlisted } => {
                use crate::i18n::{DetailKey, detail};
                let mut notice = detail(app.language, DetailKey::BridgeModelSet).replace("{name}", &name);
                if let Some(closest) = unlisted {
                    notice.push('\n');
                    notice.push_str(detail(app.language, DetailKey::BridgeModelUnlisted));
                    if let Some(closest) = closest {
                        notice.push(' ');
                        notice
                            .push_str(&detail(app.language, DetailKey::BridgeModelClosest).replace("{name}", &closest));
                    }
                }
                app.transcript.push_notice(notice);
                app.scroll.hold_newest();
            }
            Incoming::ContextCleared => app.note_context_cleared(),
            Incoming::Compacted(outcome) => {
                use horon_agent_sdk::HandoffCompaction;
                let message = match outcome {
                    HandoffCompaction::Committed { covered } => {
                        crate::i18n::detail(app.language, crate::i18n::DetailKey::BridgeCompacted)
                            .replace("{covered}", &covered.to_string())
                    }
                    HandoffCompaction::NothingToCover => {
                        crate::i18n::detail(app.language, crate::i18n::DetailKey::BridgeCompactNothing).to_string()
                    }
                    HandoffCompaction::ProviderError { detail } => {
                        crate::i18n::detail(app.language, crate::i18n::DetailKey::BridgeCompactFailed)
                            .replace("{detail}", &detail)
                    }
                    HandoffCompaction::Cancelled => {
                        crate::i18n::detail(app.language, crate::i18n::DetailKey::BridgeCompactCancelled).to_string()
                    }
                };
                app.transcript.push_notice(message);
                app.scroll.hold_newest();
            }
            Incoming::SessionArchived(archived) => {
                let key = if archived {
                    crate::i18n::DetailKey::BridgeSessionArchived
                } else {
                    crate::i18n::DetailKey::BridgeSessionRestored
                };
                app.transcript.push_notice(crate::i18n::detail(app.language, key));
                app.scroll.hold_newest();
            }
            Incoming::Exported(path) => {
                app.transcript.push_notice(
                    crate::i18n::notice(app.language, crate::i18n::NoticeKey::ExportDone).replace("{path}", &path),
                );
                app.scroll.hold_newest();
            }
            Incoming::Stats(report) => {
                app.transcript
                    .push_notice(crate::i18n::format_stats(app.language, &report));
                app.scroll.hold_newest();
            }
            Incoming::SessionInfo(report) => {
                // The panel covers the conversation, so a range marked there
                // must not answer the panel's own copy key.
                app.selection = None;
                let title = crate::i18n::screen(app.language, crate::i18n::ScreenKey::SessionInfoTitle);
                let body = crate::i18n::format_session_info(app.language, &report);
                app.info = Some(crate::overlays::info::InfoOverlay::new(title, body).with_language(app.language));
            }
            Incoming::Mcp(report) => {
                let text = crate::i18n::format_mcp_report(app.language, &report);
                app.transcript
                    .push_notice(crate::look::adapt_chrome(&text, &app.symbols).into_owned());
                app.scroll.hold_newest();
            }
            Incoming::Context(report) => {
                app.transcript.push_context(*report);
                app.scroll.hold_newest();
            }
            Incoming::Report(report) => {
                app.transcript.push_report(*report);
                app.scroll.hold_newest();
            }
            Incoming::Todos {
                session_id,
                items,
                revision,
            } => {
                changed = previously_changed;
                if app.set_todos(&session_id, items, revision) {
                    changed = Redraw::Immediate;
                }
            }
            Incoming::TodoEdit {
                session_id,
                applied,
                refusal,
                items,
                revision,
                id,
                status,
            } => {
                if app.todo_edit_reply(&session_id, applied, refusal, items, revision, (&id, &status)) {
                    changed = Redraw::Immediate;
                }
            }
            Incoming::Models { models, current } => app.show_models(models, current),
            Incoming::Tools(tools) => app.show_tools(tools),
            Incoming::Usage(snapshot) => app.usage(snapshot),
            Incoming::Resources { session_id, processes } => {
                if !app.resources.answered(&session_id, processes.as_deref()) {
                    changed = previously_changed;
                }
            }
            Incoming::RuntimeInfo {
                provider,
                model,
                effort,
                level,
            } => app.runtime_info(provider, model, effort, level),
            Incoming::DaemonSettings(settings) => app.show_daemon_settings(settings),
            Incoming::Sessions(rows) => app.show_sessions(rows),
            Incoming::Forks(rows) => app.show_forks(rows),
            Incoming::Swarm(rows) => app.show_swarm(rows),
            Incoming::ArchivedSessions(rows) => app.show_archived_sessions(rows),
            Incoming::SessionsRead { rows, archived, wanted } => {
                if !app.sessions_read(rows, archived) {
                    wanted.no_longer();
                }
            }
            Incoming::SessionsChecked { gone, unverified } => app.sessions_checked(&gone, unverified),
            Incoming::Skills { rows, unusable } => app.show_skills(rows, &unusable),
            Incoming::PackageCommands(commands) => app.show_package_commands(commands),
            Incoming::PackageCommand(outcome) => app.package_command(*outcome),
            Incoming::BackgroundJobs(rows) => app.show_jobs(rows),
            Incoming::BackgroundJobCancelled {
                call_id,
                accepted,
                reason,
                jobs,
            } => app.job_cancelled(&call_id, accepted, reason.as_deref(), jobs),
            // The answers name the ids they settle, so a steer the client no
            // longer holds changes nothing (`app::steering`).
            Incoming::Steered { id, tracked } => app.steer_accepted(&id, tracked),
            Incoming::SteerFailed { id, message, lost } => app.steer_refused(&id, &message, lost),
            Incoming::Withdrawn {
                cancelled,
                not_queued,
                purpose,
            } => app.withdrawn(&cancelled, &not_queued, purpose),
            Incoming::WithdrawFailed { ids, message, .. } => app.withdraw_failed(&ids, &message),
            Incoming::Attached { session, working_dir } => {
                // Read before the attach so the notice names what happened: the
                // same answer covers a resumed session and one just created.
                let started = app.take_pending_new_session();
                // Read before the session moves: the origin is the session the
                // fork was asked from, and the answer is the branch to record
                // it against.
                let origin = app.take_pending_fork();
                let branch = session.session_id.clone();
                if let Some(plugin) = &mut app.herdr {
                    plugin.attach(&session.session_id, working_dir.as_deref(), session.title.clone());
                }
                app.attach_session(*session, started);
                if let Some(origin) = origin {
                    app.forked_from(origin, &branch);
                }
                // The directory travels with the answer: the session's own
                // folder becomes the completion root, and an answer that names
                // none turns path completion off rather than keeping the
                // folder the client was launched in.
                app.apply_session_directory(working_dir.as_deref());
            }
            Incoming::RetryingTurn => {
                app.transcript.push_notice(crate::i18n::detail(
                    app.language,
                    crate::i18n::DetailKey::RetryContinuing,
                ));
                app.scroll.hold_newest();
            }
            Incoming::GoingOn => app.going_on(),
            Incoming::NothingGoesOn => app.nothing_goes_on(),
            Incoming::RetryRefused(message) => app.retry_refused(&message),
            Incoming::RequestFailed(message) => app.request_failed(&message),
            Incoming::MemorySettingsNotice(message) => {
                let localized = crate::i18n::command_failure(app.language, &message).into_owned();
                if let Some(overlay) = app.overlay.as_mut() {
                    overlay.notice(localized.clone());
                }
                app.transcript.push_notice(localized);
            }
            Incoming::SideStarted { id, session_id } => app.side_started(id, session_id),
            Incoming::SideAppend { id, text } => app.side_append(id, &text),
            Incoming::SideAnswer { id, answer } => app.side_answer(id, answer),
            Incoming::SideProgress { id, line } => app.side_progress(id, line),
            Incoming::SideNotice { id, line } => app.side_notice(id, line),
            Incoming::SideDone { id, answer } => app.side_done(id, answer),
            Incoming::SideFailed { id, message } => app.side_failed(id, message),
            Incoming::Closed(message) => app.disconnect(&message),
            Incoming::Reconnecting => app.reconnecting(),
            Incoming::ReconnectFailed(reason) => app.reconnect_failed(reason),
            Incoming::Reconnected {
                session,
                working_dir,
                replaced,
            } => {
                if let Some(plugin) = &mut app.herdr {
                    plugin.attach(
                        &session.session_id,
                        working_dir.as_deref().or(app.cwd.as_deref()),
                        session.title.clone(),
                    );
                }
                app.reconnected(*session, working_dir, replaced);
            }
        }
    }
    changed
}

/// Send what the loop owes the harness on this pass; `true` when an action
/// went out, which changes the screen.
///
/// A follow-up typed during a turn waits for that turn, and this is the one
/// place it is sent, right after the event that ended the turn. Requests an
/// event produced (taking steers back, sending them again) leave first, so a
/// follow-up never overtakes them. A model cycle pressed before the catalog was
/// known walks once the answer is in. The `resources` reading is asked for on
/// its own clock and changes nothing until it answers.
pub(crate) fn dispatch_owed(app: &mut App, commands: &Waking<Command>) -> bool {
    let mut sent = false;
    while let Some(action) = app.outbox.pop_front() {
        dispatch(app, commands, action);
        sent = true;
    }
    if let Some(action) = app.take_queued() {
        dispatch(app, commands, action);
        sent = true;
    }
    if let Some(action) = app.take_model_cycle() {
        dispatch(app, commands, action);
        sent = true;
    }
    if let Some(action) = app.take_catalog_request() {
        dispatch(app, commands, action);
        sent = true;
    }
    let shown = app.statusline.shows(crate::statusline::SegmentId::Resources) && !app.disconnected;
    // A failed send means the bridge thread is gone and its own `Closed` event
    // says so; here the segment only stops waiting for a reading that cannot come.
    if app
        .resources
        .due(app.session_id.as_deref(), shown, app.pending_turn, Instant::now())
        && commands.send(Command::Resources).is_err()
        && let Some(session) = app.session_id.clone()
    {
        app.resources.answered(&session, None);
    }
    sent
}

/// Send one user action to the bridge thread.
pub(crate) fn dispatch(app: &mut App, commands: &Waking<Command>, action: Action) {
    let command = match action {
        // The message leaves the client here: each image anchor becomes the
        // `[Image #k]` marker where it sat, and the images follow in that order.
        Action::Send(text) => {
            let (text, images) = app.attachments.outgoing(&text);
            Command::Text(text, images)
        }
        // A steered message keeps its images exactly as a send does.
        Action::Steer { id, text, session_id } => {
            let (text, images) = app.attachments.outgoing(&text);
            Command::Steer {
                session_id,
                id,
                text,
                images,
            }
        }
        Action::Withdraw {
            ids,
            purpose,
            session_id,
        } => Command::Withdraw {
            session_id,
            ids,
            purpose,
        },
        Action::Cancel => Command::Cancel,
        Action::Retry => Command::Retry,
        Action::CancelBackgroundTerminal(call_id) => Command::CancelBackgroundTerminal(call_id),
        Action::Approval {
            request_id,
            approved,
            always,
        } => Command::Approval {
            request_id,
            approved,
            always,
        },
        Action::Ask { ask_id, answers } => Command::Ask { ask_id, answers },
        Action::Runtime { command, arguments } => Command::Runtime { command, arguments },
        Action::TodoStatus(request) => Command::SetTodoStatus {
            session_id: request.session_id,
            expected_revision: request.revision,
            id: request.id,
            status: request.status,
        },
        Action::PackageCommand {
            package_id,
            command,
            arguments,
            display,
        } => Command::PackageCommand {
            package_id,
            command,
            arguments,
            display,
        },
        Action::Stats => Command::Stats,
        Action::SessionInfo => Command::SessionInfo,
        Action::Context(command) => Command::Context(command),
        Action::Model(name) => Command::Model(name),
        Action::Effort(level) => Command::Effort(level),
        Action::Models => Command::Models,
        // The directory is the one the client is working in, which is what
        // makes the list the sessions of this project rather than of the
        // daemon's whole history.
        Action::Sessions | Action::ArchivedSessions => Command::Sessions {
            working_dir: app.cwd.clone(),
            archived: matches!(action, Action::ArchivedSessions),
        },
        Action::Archive(session_id) => Command::Archive {
            session_id,
            archived: true,
        },
        Action::Restore(session_id) => Command::Archive {
            session_id,
            archived: false,
        },
        // The swarm is the attached session's own: the bridge narrows the rows
        // to its children before the list reaches the screen, so no directory
        // or filter is passed for it.
        Action::Swarm => Command::Swarm,
        // The new session starts where the client is working, so the list of
        // sessions it appears in is the one `/switch` shows.
        Action::NewSession => Command::NewSession {
            working_dir: app.cwd.clone(),
            delete: None,
        },
        Action::DeleteSession(old) => Command::NewSession {
            working_dir: app.cwd.clone(),
            delete: Some(old),
        },
        Action::Attach(session_id) => Command::Attach(session_id),
        Action::SideQuestion { id, question, boundary } => Command::SideQuestion { id, question, boundary },
        Action::Forks => Command::Forks,
        Action::Fork(boundary) => Command::Fork(boundary),
        Action::Rename(title) => Command::Rename(title),
        Action::CheckSessions(sessions) => Command::CheckSessions(sessions),
        // The user opened the list, so a failure is theirs to see and the
        // request announces itself.
        Action::Skills => Command::Skills { announce: true },
        Action::Tools => Command::Tools,
        Action::BackgroundJobs => Command::BackgroundJobs,
        Action::Export(path) => Command::Export { path },
        // The frame loop answers these two: the editor needs the terminal that
        // loop is drawing on, so the action never reaches the bridge thread.
        Action::EditDraft | Action::OpenArtifact(_) => return,
        Action::DaemonSettings => Command::DaemonSettings,
        Action::Quit => {
            app.running = false;
            return;
        }
    };
    if let Err(error) = commands.send(command) {
        // A request that never left the client has the same effect as one the
        // harness refused: whatever was waiting for its answer has to stop
        // waiting, and a list left on screen would swallow every key.
        app.request_failed(&format!(
            "{}: {error}",
            crate::i18n::session(app.language, crate::i18n::SessionKey::DisconnectBridgeStopped)
        ));
    }
}

/// Hand the draft to the user's editor, then take the draft back.
///
/// The program is resolved before the screen is given up: a client with no
/// `VISUAL` or `EDITOR` has nothing to hand the terminal to, and must not blink
/// it to say so. A missing program, a failed exit, a file that cannot be read,
/// a path the editor swapped for a link or text that is not UTF-8 all leave the
/// draft on screen exactly as it was, because the alternative is losing what the
/// user typed to a program that never saved it.
///
/// Nothing is sent when the text comes back: the draft is where an edit ends,
/// and the key that sends it is still the user's to press.
///
/// Returns the sentence that ends the session when the screen did not come back.
/// A terminal that refused raw mode or the alternate screen cannot be drawn on
/// or read from, so the loop stops rather than painting escapes over the shell;
/// a refused paste or title is a warning and the client keeps running.
pub(crate) fn hand_over_draft<B>(
    terminal: &mut ratatui::Terminal<B>,
    app: &mut App,
    title: &mut crate::title::WindowTitle,
    input: &mut TerminalInput,
    mouse_captured: &mut bool,
) -> Option<String>
where
    B: ratatui::backend::Backend,
    B::Error: std::fmt::Display,
{
    let program = match crate::editor::Program::from_environment() {
        Ok(program) => program,
        Err(problem) => {
            app.warn(format!("editor: {problem}"));
            return None;
        }
    };
    // The editor sees each image as its `[Image #N]` marker and a pasted text
    // as its text; a marker it gives back for one of those images is that
    // image's chip again.
    let draft = app.input.text();
    let shown = app.attachments.to_editor(&draft).into_owned();
    let handed = with_terminal(terminal, app, title, input, mouse_captured, || {
        crate::editor::edit(&shown, &program)
    });
    let outcome = match handed {
        Ok(outcome) => outcome,
        // The edit is not applied, because there is no frame left to show it
        // in; the caller restores what it can and prints this sentence on the
        // shell's screen.
        Err(error) => return Some(format!("cannot take the terminal back after the editor: {error}")),
    };
    match outcome {
        Ok(text) => {
            app.history.reset();
            app.input.set_text(&app.attachments.from_editor(&text, &draft));
            app.sync_slash();
        }
        Err(problem) => app.warn(format!("editor: {problem}")),
    }
    None
}

/// Open a retained artifact as a private copy in the user's editor.
///
/// The path arrived resolved, so a missing artifact or an address outside this
/// session never reaches this point and the screen is never given up for one.
/// The program is resolved before the hand-over for the same reason the draft
/// editor does it: a client with no `VISUAL` or `EDITOR` has nothing to hand the
/// terminal to and must not blink it to say so.
///
/// Nothing is read back: an edit lands in the copy, which is removed with the
/// editor's directory, and the retained artifact is only ever read. Returns the
/// sentence that ends the session when the screen did not come back, exactly as
/// [`hand_over_draft`] does.
pub(crate) fn hand_over_artifact<B>(
    terminal: &mut ratatui::Terminal<B>,
    app: &mut App,
    title: &mut crate::title::WindowTitle,
    input: &mut TerminalInput,
    mouse_captured: &mut bool,
    path: &std::path::Path,
) -> Option<String>
where
    B: ratatui::backend::Backend,
    B::Error: std::fmt::Display,
{
    let program = match crate::editor::Program::from_environment() {
        Ok(program) => program,
        Err(problem) => {
            app.warn(format!("editor: {problem}"));
            return None;
        }
    };
    let source = path.to_path_buf();
    let handed = with_terminal(terminal, app, title, input, mouse_captured, || {
        crate::editor::open_copy(&source, &program)
    });
    let outcome = match handed {
        Ok(outcome) => outcome,
        Err(error) => return Some(format!("cannot take the terminal back after the editor: {error}")),
    };
    match outcome {
        Ok(()) => {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            app.transcript.push_notice(
                crate::i18n::detail(app.language, crate::i18n::DetailKey::ArtifactOpenedCopy).replace("{name}", &name),
            );
        }
        Err(problem) => app.warn(format!("editor: {problem}")),
    }
    None
}

/// Give the terminal to the editor for one run, then take it back.
///
/// `run` is the editor itself. Its result is handed back only when the screen
/// came back: without a screen there is no frame to apply a change in and no key
/// to read, so the caller ends the session with the returned sentence instead.
/// A refused paste or title is a warning, exactly as at startup, and the client
/// keeps running.
///
/// The take-back failure is the [`std::io::Result`] `take_back` produced, passed
/// on unchanged; the caller writes the sentence because only it knows what to do
/// with the edit that was already made.
fn with_terminal<B, T>(
    terminal: &mut ratatui::Terminal<B>,
    app: &mut App,
    title: &mut crate::title::WindowTitle,
    input: &mut TerminalInput,
    mouse_captured: &mut bool,
    run: impl FnOnce() -> T,
) -> std::io::Result<T>
where
    B: ratatui::backend::Backend,
    B::Error: std::fmt::Display,
{
    input.release();
    crate::terminal::hand_over();
    let outcome = run();
    let resumed = crate::terminal::take_back(terminal);
    // The hand-over released the wheel; the frame loop captures it again at the
    // top of the next pass when the setting asks for it.
    *mouse_captured = false;
    // Stop before writing any more terminal state if restoration failed.
    resumed?;
    // A refusal is a warning, not a reason to stop, exactly as at startup: the
    // paste then arrives as ordinary keystrokes the editor already handles.
    if let Err(error) = crate::paste::enable() {
        app.warn(format!("paste: {error}"));
    }
    // The hand-over popped the key reports with the rest of the modes; the
    // screen is ours again, so they go back on the stack it keeps.
    if let Err(error) = crate::keyboard::enable() {
        app.warn(format!("keyboard: {error}"));
    }
    if title.enabled() {
        title.forget_label();
        let state_supported = title.state_supported();
        if let Err(error) = title.show(&crate::window::label(app, state_supported)) {
            app.warn(format!("title: {error}"));
        }
    }
    Ok(outcome)
}

/// Keep the terminal's mouse capture in step with `transcript.mouse_scroll`.
///
/// Capture takes the wheel and the terminal's own text selection together, which
/// is why it is a setting and why it is released the moment the setting goes off.
/// A terminal that refuses the sequence is not a reason to stop: the wheel then
/// does nothing and the pane still scrolls from the keyboard, so the refusal is
/// reported once and the setting is turned back off.
pub(crate) fn sync_mouse_capture(app: &mut App, captured: &mut bool) -> bool {
    if *captured == app.mouse_scroll {
        return false;
    }
    if app.mouse_scroll {
        match scroll::enable_mouse() {
            Ok(()) => *captured = true,
            Err(error) => {
                app.mouse_scroll = false;
                app.warn(format!("mouse: {error}"));
            }
        }
        return true;
    }
    if !scroll::disable_mouse() {
        app.warn(crate::i18n::session(
            app.language,
            crate::i18n::SessionKey::MouseReleaseRefused,
        ));
    }
    *captured = false;
    true
}

/// Write the copy the app queued, if any, and say what became of it.
///
/// The terminal is the only clipboard this client has, so the terminal is asked
/// first: one that cannot take the sequence gets a sentence naming why, and the
/// text stays on screen for the terminal's own selection instead of a copy that
/// silently never arrives. A copy that does leave is reported with what it
/// carried, because the cap and the control-character filter can both change it.
pub(crate) fn flush_copy(app: &mut App, out: &mut impl std::io::Write, env: impl Fn(&str) -> Option<String>) -> bool {
    let Some(request) = app.take_copy() else {
        return false;
    };
    let lang = app.language;
    if let Err(refusal) = clipboard::support(&env) {
        let reason = localized_copy_refusal(lang, refusal);
        let message = crate::i18n::notice(lang, crate::i18n::NoticeKey::CopyTerminalUnsupported)
            .replace("{reason}", reason)
            .replace("{label}", &request.label);
        note_on_panel(app, &message);
        app.warn(message);
        app.scroll.hold_newest();
        return true;
    }
    let prepared = clipboard::prepare(&request.text);
    let Some(sequence) = clipboard::sequence(&prepared) else {
        let message =
            crate::i18n::notice(lang, crate::i18n::NoticeKey::CopyHoldsNothing).replace("{label}", &request.label);
        note_on_panel(app, &message);
        app.warn(message);
        app.scroll.hold_newest();
        return true;
    };
    match clipboard::write(out, &sequence) {
        Ok(()) => {
            let notice = copy_notice(lang, &request.label, &prepared);
            note_on_panel(app, &notice);
            app.transcript.push_notice(notice);
            app.scroll.hold_newest();
        }
        Err(error) => {
            let message = crate::i18n::notice(lang, crate::i18n::NoticeKey::CopyWriteFailed)
                .replace("{error}", &error.to_string());
            note_on_panel(app, &message);
            app.warn(message);
            app.scroll.hold_newest();
        }
    }
    true
}

/// Localize a clipboard OSC 52 refusal reason.
fn localized_copy_refusal(lang: horon_agent_tool_types::Language, refusal: clipboard::Refusal) -> &'static str {
    use crate::i18n::{self, NoticeKey};
    match refusal.reason() {
        "copying through the terminal is off (HORON_TUI_OSC52)" => i18n::notice(lang, NoticeKey::CopyRefusalDisabled),
        "tmux passes a copy on only with `set -g set-clipboard on`; with that, start with HORON_TUI_OSC52=1" => {
            i18n::notice(lang, NoticeKey::CopyRefusalTmux)
        }
        "screen forwards no OSC 52" => i18n::notice(lang, NoticeKey::CopyRefusalScreen),
        "this terminal has not declared OSC 52 support" => i18n::notice(lang, NoticeKey::CopyRefusalUndeclared),
        other => other,
    }
}

/// Repeat a copy's outcome in the `/session` panel's footer while it is open:
/// the conversation line that reports it is hidden under the panel.
fn note_on_panel(app: &mut App, message: &str) {
    if let Some(info) = app.info.as_mut() {
        info.set_note(message);
    }
}

/// The line the transcript keeps after a copy left the client.
fn copy_notice(lang: horon_agent_tool_types::Language, label: &str, prepared: &Prepared) -> String {
    let characters = prepared.text.chars().count();
    let mut extra = String::new();
    if prepared.truncated {
        extra.push_str(
            &crate::i18n::notice(lang, crate::i18n::NoticeKey::CopyExtraCutBytes)
                .replace("{bytes}", &prepared.total.to_string()),
        );
    }
    if prepared.dropped > 0 {
        extra.push_str(
            &crate::i18n::notice(lang, crate::i18n::NoticeKey::CopyExtraDroppedCtrl)
                .replace("{n}", &prepared.dropped.to_string()),
        );
    }
    crate::i18n::screen(lang, crate::i18n::ScreenKey::NoticeCopied)
        .replace("{label}", label)
        .replace("{characters}", &characters.to_string())
        .replace("{extra}", &extra)
}

/// Draw the one frame this pass owes, if any.
///
/// A settings file, the settings screen and a launch flag all end in one
/// applied snapshot, so the cadence is adopted here and a changed preset takes
/// effect without waiting for the next event. A frame is due when something
/// changed, when the scheduler says the spinner is due, or on its first pass;
/// an idle screen reaches none of those and is left untouched.
pub(crate) fn draw_due<W>(
    terminal: &mut Terminal<CrosstermBackend<W>>,
    app: &mut App,
    frames: &mut Frames,
    input: &mut TerminalInput,
    changed: bool,
) -> Result<(), String>
where
    W: std::io::Write,
{
    frames.retune(app.motion);
    // A drag held past the pane's edge keeps scrolling, one row a pass.
    if changed || app.drag_autoscroll() {
        frames.request();
    }
    if frames.pending
        && app.prompt.is_none()
        && !app.input_blocked
        && frames.last_draw.elapsed() < CATCH_UP
        // A keyboard that cannot be read is reported by the loop's own read.
        && matches!(input.waiting(), Ok(true))
    {
        return Ok(());
    }
    let Some(frame) = frames.due(app.animating(), Instant::now()) else {
        return Ok(());
    };
    app.motion_frame = frame;
    crate::draw_synchronized(terminal, app).map_err(|error| error.to_string())
}

/// Schedule automatic frames without delaying input or advancing the spinner
/// on every redraw. The loop supplies one timestamp per scheduling pass.
pub(crate) struct Frames {
    motion: crate::settings::Motion,
    pending: bool,
    stream: bool,
    last_draw: Instant,
    last_spinner: Option<Instant>,
    frame: usize,
}

impl Frames {
    pub fn new(motion: crate::settings::Motion, now: Instant) -> Self {
        Self {
            motion,
            pending: true,
            stream: false,
            last_draw: now,
            last_spinner: None,
            frame: 0,
        }
    }

    /// Apply a new cadence immediately and restart the indicator.
    pub fn retune(&mut self, motion: crate::settings::Motion) {
        if self.motion != motion {
            self.motion = motion;
            self.last_spinner = None;
            self.frame = 0;
            self.request();
        }
    }

    pub fn request(&mut self) {
        self.pending = true;
    }

    pub fn request_stream(&mut self) {
        self.stream = true;
    }

    /// How long the loop may rest: until text that arrived between two frames
    /// may be drawn, [`REST`] while watching or dragging, [`STILL_REST`] when
    /// files are polled, and `None` (park indefinitely) when an OS file watcher
    /// owns live reloads.
    pub fn idle_rest(&self, watching: bool, polled_files: bool, now: Instant) -> Option<Duration> {
        let since = now.duration_since(self.last_draw);
        if self.stream {
            Some(self.motion.stream_interval().saturating_sub(since).min(REST))
        } else if watching || since < STILL_AFTER {
            Some(REST)
        } else if polled_files {
            Some(STILL_REST)
        } else {
            None
        }
    }

    pub fn due(&mut self, animate: bool, now: Instant) -> Option<usize> {
        let mut spinner_due = false;
        if let Some(interval) = self.motion.frame_interval().filter(|_| animate) {
            let last = *self.last_spinner.get_or_insert(now);
            spinner_due = now.duration_since(last) >= interval;
        } else {
            self.last_spinner = None;
            self.frame = 0;
        }

        let automatic =
            (self.stream || spinner_due) && now.duration_since(self.last_draw) >= self.motion.stream_interval();
        if !self.pending && !automatic {
            return None;
        }
        if spinner_due {
            self.last_spinner = Some(now);
            self.frame = self.frame.wrapping_add(1);
        }
        self.pending = false;
        self.stream = false;
        self.last_draw = now;
        Some(self.frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Motion;

    #[test]
    fn only_a_still_screen_with_nothing_to_watch_rests_long() {
        let drawn = Instant::now();
        let mut frames = Frames::new(Motion::default(), drawn);
        let rest = |frames: &Frames, watching, polled, after| {
            frames
                .idle_rest(watching, polled, drawn + Duration::from_millis(after))
                .map(|duration| duration.as_millis())
        };
        assert_eq!(rest(&frames, false, true, 1_000), Some(500));
        assert_eq!(rest(&frames, false, false, 1_000), None);
        assert_eq!(rest(&frames, true, false, 1_000), Some(50));
        assert_eq!(
            rest(&frames, false, false, 100),
            Some(50),
            "a drag draws in every pass and must go on"
        );
        frames.request_stream();
        assert_eq!(
            rest(&frames, false, false, 1_000),
            Some(0),
            "text is waiting for its frame"
        );
    }
}
