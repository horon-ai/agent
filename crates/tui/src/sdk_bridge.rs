//! The bridge between the UI thread and the SDK.
//!
//! `horon-agent-sdk` is a synchronous client: `connect`, `create_session`,
//! `events` and `send_message` all block. A TUI that called them on its own
//! thread would freeze while a request is in flight, so this module moves them
//! to one background thread and speaks to the UI in two directions: commands
//! in, events out.
//!
//! Everything here is deliberately thin. It owns no rendering and no policy;
//! it maps a [`Command`] to the SDK call of the same name and forwards
//! [`ApiEvent`]s unchanged.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use horon_agent_sdk::api::{ApiEvent, ApiRequest, HandoffCompaction, PermissionDecision};
use horon_agent_sdk::{
    ConnectOptions, Error, ErrorKind, EventStream, HistoryMessage, HoronAgentClient, RuntimeCommand, SessionInfo,
};
use time::OffsetDateTime;

use crate::context::ContextReport;

mod daemon_settings;
mod export;
mod jobs;
mod messages;
mod package_commands;
mod reconnect;
mod retry;
mod runtime;
mod sessions;
mod side;
mod skills;
mod steer;
mod swarm;

#[cfg(test)]
mod jobs_tests;

#[cfg(test)]
mod package_tests;

#[cfg(test)]
mod runtime_tests;

#[cfg(test)]
mod steer_tests;

#[cfg(test)]
mod sessions_tests;

#[cfg(test)]
mod side_tests;

#[cfg(test)]
mod skills_tests;

pub use jobs::BackgroundJobRow;
pub use messages::{Command, Incoming, WithdrawPurpose};
pub use package_commands::PackageOutcome;
pub use swarm::SwarmRow;

/// How long the bridge waits for a command before it pumps the event stream
/// again. Short enough that keystrokes feel instant.
const COMMAND_POLL: Duration = Duration::from_millis(20);

/// How long one event read blocks. Long enough that an idle client is not a
/// busy loop; short enough that a command is picked up promptly.
const EVENT_POLL: Duration = Duration::from_millis(30);

/// How many ready events one pass forwards before it hands control back.
///
/// A stream faster than the UI must not be throttled to one event per pass,
/// but the pass still has to end somewhere: the bound is what keeps a burst
/// from starving the command queue and the exit conditions.
const EVENT_BATCH: usize = 256;

/// One row of the session picker, as the bridge built it.
///
/// The label is the session's title, the first thing the user said in it, or
/// its id, in that order: a session whose metadata never filled in is still a
/// row somebody can pick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    /// What attaching to this row asks the harness for.
    pub id: String,
    /// What the row reads as.
    pub label: String,
    /// The time it was last written, or its status when it has no timestamp.
    pub detail: String,
    /// Whether this is the session the client is attached to.
    pub current: bool,
    /// The lines the picker's preview pane shows while this row is selected.
    ///
    /// Built once, when the row is: a preview assembled while drawing would
    /// read the stored conversation again on every frame.
    pub preview: Vec<String>,
}

/// One skill the harness reports, as the skill list shows it.
///
/// The fields are what the payload carries for every installed skill: an older
/// harness may omit any of them but the name, so the rest are optional here
/// rather than refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillRow {
    /// The name the harness knows it by, and what `/skill:<name>` addresses.
    pub name: String,
    /// The description it gives it, on one line.
    pub description: String,
    /// The file the skill was read from, when the harness names one.
    pub path: Option<String>,
    /// The tools the skill may use, empty when the harness names none.
    pub allowed_tools: Vec<String>,
}

/// One recorded boundary the fork picker offers, as the bridge built it.
///
/// `boundary` is the stored message id the daemon will resolve, never an index:
/// a message that has since left the session's head comes back as an error
/// rather than forking the wrong prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkRow {
    /// The stored message id the fork request carries.
    pub boundary: String,
    /// What the row reads as: the first line of the message it forks before.
    pub label: String,
    /// A short second column naming the message's place in the history.
    pub detail: String,
    /// Lines the preview pane shows while this row is selected.
    pub preview: Vec<String>,
}

/// A session the bridge attached to, and what the client needs to show it.
#[derive(Debug, Clone, PartialEq)]
pub struct AttachedSession {
    /// The status line's description, naming the new session.
    pub description: String,
    /// The session id the connection now follows.
    pub session_id: String,
    /// The lifecycle status the harness reported for it.
    pub status: String,
    /// The model serving it, when the catalog answered.
    pub model: Option<String>,
    /// The reasoning effort the harness reported for that model, trimmed.
    ///
    /// It belongs to the session being attached to, so it is filled from the
    /// session's own runtime report rather than left over from the one the
    /// client is leaving.
    pub effort: Option<String>,
    /// The stored conversation, oldest first.
    pub history: Vec<HistoryMessage>,
    /// The title the harness holds for it, trimmed, when it has one.
    ///
    /// It names the terminal window, so a stack of terminals says which session
    /// each one belongs to.
    pub title: Option<String>,
}

/// The handles one connected UI keeps.
pub struct Runtime {
    pub session_id: String,
    /// Queue to the bridge thread.
    pub commands: Sender<Command>,
    /// Queue from the bridge thread.
    pub events: Receiver<Incoming>,
    /// One-line description of what the client is attached to.
    pub description: String,
    /// The directory the session was opened in, as the daemon reports it.
    ///
    /// A create answers with the directory it was asked for, so `--cwd` and
    /// the session keep one workspace; a resume answers with the directory the
    /// session already has. `None` when the daemon names none, and the launch
    /// directory is used instead.
    pub workspace: Option<String>,
    /// Whether the session runs on this machine.
    ///
    /// True only for the client's own daemon. `connect_options` in
    /// [`crate::run`] leaves `--socket` unset, so `HoronAgentClient::connect`
    /// resolves `api_socket_path()` — this user's runtime directory
    /// (`crates/harness-api/src/sockets.rs`) — and its `ensure_runtime` starts
    /// that daemon here. An explicit socket, or one the
    /// `HORON_AGENT_API_SOCKET` override names, may be an SSH forward or a
    /// remote bridge instead, and the paths in that session's report belong to
    /// the other machine.
    pub local: bool,
    /// The endpoint this connection reached, which scopes client-local state.
    ///
    /// Session ids need only be unique inside one daemon, so a pin stored for
    /// one endpoint must never be read as naming a session of another. The
    /// socket the connection used is that name.
    pub scope: String,
}

/// Connect, attach to or create a session, and start the bridge thread.
///
/// `attach` is a session id to resume instead of creating a new session.
/// `working_dir` only applies when a session is created; attaching to an
/// existing session keeps the directory it already has.
///
/// The error is a sentence a user can act on, not a protocol code: it is drawn
/// in the failure banner exactly as it arrives.
///
/// The typed SDK error decides the sentence, because the three ways the first
/// connection fails need different fixes: a daemon that is not running, a
/// client and daemon built against different protocol versions, and a session
/// id the daemon does not have.
pub fn connect(options: ConnectOptions, attach: Option<&str>, working_dir: Option<&str>) -> Result<Runtime, String> {
    let socket = options
        .socket_path
        .clone()
        .unwrap_or_else(horon_agent_sdk::api::api_socket_path);
    // Kept before the connection takes the options: `/new` needs a connection
    // of its own, because one connection gets one session from its first
    // create. It also records whether the endpoint is this user's own daemon
    // (see `Dial::local`).
    let dial = sessions::Dial::of(&options);
    let local = dial.local;
    let client = HoronAgentClient::connect(options).map_err(|error| sessions::explain_connect(&error, &socket))?;
    // Subscribed before the request, because the identity event (provider,
    // model, reasoning effort) is published while the request is in flight: the
    // daemon answers a create's catalog probe, and a stream opened after the
    // answer only catches it when that reply happens to arrive last.
    //
    // Unfiltered in both cases: the daemon rewrites a typed session prefix to
    // the full id, so a subscription filtered by what the user typed would drop
    // every event of the session it just attached to. The worker applies the
    // filter that matters, against the id the answer names.
    let stream = client.events(None);
    let where_ = socket.display().to_string();
    let (session, initial_attached) = sessions::open_initial(&client, attach, working_dir, &where_)?;
    let session_id = session.session_id.clone();
    let workspace = session.working_dir.clone();
    let (command_tx, command_rx) = mpsc::channel();
    let (event_tx, event_rx) = mpsc::channel();
    let description = format!("{} · {}", socket.display(), session_id);
    if let Some((attached, attached_dir)) = initial_attached {
        event_tx
            .send(Incoming::Attached {
                session: Box::new(attached),
                working_dir: attached_dir,
            })
            .map_err(|error| format!("could not queue initial session history: {error}"))?;
    }
    let worker_client = client.clone();
    thread::Builder::new()
        .name("horon-tui-bridge".to_string())
        .spawn({
            let followed = (session_id, workspace.clone());
            move || run_worker(worker_client, stream, followed, where_, dial, command_rx, event_tx)
        })
        .map_err(|error| format!("could not start the harness bridge thread: {error}"))?;
    Ok(Runtime {
        session_id: session.session_id,
        commands: command_tx,
        events: event_rx,
        description,
        workspace,
        local,
        scope: socket.display().to_string(),
    })
}

/// The bridge thread: alternate between pumping events and reading commands.
///
/// `session_id` and `stream` are the session the thread follows, so they move
/// when the session changes, and everything after the move (sends, cancels,
/// answers) names the session that is now current. The two changes differ in
/// what they move: an attach retargets the one connection the SDK already
/// holds, while a new session opens a second connection, creates its session
/// there and leaves the first — a connection gets one session, from its first
/// create.
fn run_worker(
    mut client: HoronAgentClient,
    mut stream: EventStream,
    followed: (String, Option<String>),
    socket: String,
    dial: sessions::Dial,
    commands: Receiver<Command>,
    events: Sender<Incoming>,
) {
    // The directory travels with the session so a reconnect that finds it gone
    // can open the replacement where the user was working.
    let (mut session_id, mut working_dir) = followed;
    // One answer before the first keystroke, so the first frame already names
    // the model and the effort instead of waiting for a message to learn them.
    // A failure is one notice and nothing else: the identity event that follows
    // the connect fills the same fields, and a status line that stays blank is
    // better than a client that cannot start.
    // The model the first report names is kept: an identity event that names it
    // again says nothing about the route, so it costs no second report.
    let mut usage_model = None;
    match runtime::read(&client, &session_id) {
        Ok(None) => {}
        Ok(Some(incoming)) => {
            if let Incoming::RuntimeInfo { model, .. } = &incoming {
                usage_model = model.clone();
            }
            if events.send(incoming).is_err() {
                return;
            }
        }
        Err(error) => {
            let notice = Incoming::Notice(format!("could not read the runtime info: {error}"));
            if events.send(notice).is_err() {
                return;
            }
        }
    }
    // The list behind `/skills`, read once so the first `/skills` already has
    // rows and so a listed name resolves before the user opens it.
    if !report_skills(&events, skills::read(&client, &session_id, false)) {
        return;
    }
    // The commands the installed packages supply, read for the same reason: a
    // listed name resolves before the user types it, and `/help` lists the
    // section without a round trip.
    if !report_package_commands(&events, package_commands::read(&client, &session_id)) {
        return;
    }
    if !report_todos(&events, &client, &session_id) {
        return;
    }
    // The cumulative totals, the route's window and the spend estimate, read
    // once here rather than per frame. A harness that does not serve the report
    // is skipped before the request, so a segment it cannot fill stays empty
    // instead of warning on every start.
    if !report_usage(&events, &client, &session_id) {
        return;
    }
    let mut held = steer::Held::default();
    loop {
        // The connection flag is read by the pump so a dead transport is
        // reported even while the client sits idle with nothing to send.
        let mut refresh_todos = false;
        let mut refresh_usage = false;
        let step = pump(
            &events,
            |timeout| {
                stream.next_result_timeout(timeout).inspect(|event| {
                    match event {
                        Some(ApiEvent::TodoChanged { session_id: owner }) if owner == &session_id => {
                            refresh_todos = true
                        }
                        // A model change moves the route, and with it the
                        // window the percentage divides by and the price the
                        // estimate was made at. The event reaches the UI on its
                        // own; this is the one place the reading is refreshed.
                        // An identity event that names the model already read
                        // (an effort change, a repeat after an attach) says
                        // nothing new about the route, so it costs no request.
                        Some(ApiEvent::ModelInfo {
                            session_id: owner,
                            model,
                            ..
                        }) if owner == &session_id && *model != usage_model => {
                            usage_model = model.clone();
                            refresh_usage = true
                        }
                        Some(_) | None => {}
                    }
                })
            },
            || client.is_closed(),
            &session_id,
        );
        if !matches!(step, Step::UiGone | Step::Closed) {
            if refresh_todos && !report_todos(&events, &client, &session_id) {
                return;
            }
            if refresh_usage && !report_usage(&events, &client, &session_id) {
                return;
            }
        }
        if !held.release(&events, step) {
            return;
        }
        match step {
            Step::UiGone => return,
            // A manual reload closes the socket for the handoff.
            // The session survives it, so the worker attaches to it again.
            Step::Closed => {
                let followed = (&mut client, &mut stream, &mut session_id, &mut working_dir);
                if !reconnect::recover(&dial, &socket, &events, followed) {
                    return;
                }
            }
            // A steer and a withdraw are answered apart and held (`steer::Held`).
            flowing => match held.serve(&client, &session_id, take_command(&commands, flowing == Step::Flowing)) {
                CommandPoll::Command(command) => {
                    // The text is captured before the command is moved, so a
                    // failure can hand it back to the client.
                    let mut sent_text = match &command {
                        Command::Text(text, _) => Some(text.clone()),
                        _ => None,
                    };
                    let description = messages::describe(&command);
                    // The commands that create or move a session answer here
                    // rather than in `serve`, because each also touches the
                    // connection the worker holds. The create and the attach
                    // subscribe before the request leaves: the daemon publishes
                    // the new session's identity (provider, model, reasoning
                    // effort) while the request is in flight, and a stream
                    // opened after the answer would drop it. An attach retargets
                    // the one connection; a create gets a connection of its own,
                    // because the daemon answers a second subscribe on one
                    // connection with the session it already has. A failed dial
                    // or create moves nothing, which keeps the session the
                    // client shows attached and answering.

                    // Whether the answer moves the worker to another session,
                    // which is also when the skills of the one left behind stop
                    // being the client's.
                    let resets_session = matches!(
                        &command,
                        Command::NewSession { .. } | Command::Attach(_) | Command::Fork(_)
                    );
                    let applies_preset = matches!(&command, Command::Runtime { command: horon_agent_sdk::RuntimeCommand::ModelPreset, arguments } if arguments.first().is_some_and(|action| action == "apply"));
                    let sets_memory = matches!(
                        &command,
                        Command::Runtime { command: horon_agent_sdk::RuntimeCommand::Memory, arguments }
                            if matches!(arguments.as_slice(), [a, b, ..] if (a == "config" && b == "set") || (a == "backend" && b == "global"))
                    );
                    let mut delete_left = match &command {
                        Command::NewSession { delete, .. } => delete.clone(),
                        _ => None,
                    };
                    let served = match command {
                        Command::NewSession { working_dir, .. } => {
                            match sessions::created(&dial, working_dir.as_deref(), &socket) {
                                Ok((fresh, next, attached, working_dir)) => {
                                    client = fresh;
                                    sessions::follow(&attached, next, &mut session_id, &mut stream);
                                    Ok(Some(Incoming::Attached {
                                        session: Box::new(attached),
                                        working_dir,
                                    }))
                                }
                                Err(error) => Err(error),
                            }
                        }
                        // A side question is the one command whose answer does
                        // not return here: the worker keeps following the
                        // parent while a second thread drives the child, and
                        // every result of it arrives as a `Side*` delivery.
                        Command::SideQuestion { id, question, boundary } => {
                            // Refused before any fork, so an older daemon can
                            // never hand back a wide child under a read-only
                            // request it does not understand.
                            if !client.supports("consult_fork_v1") {
                                side::fail(
                                    &events,
                                    id,
                                    "this harness cannot create a read-only side session; update the daemon",
                                );
                            } else {
                                side::start(&session_id, id, dial.clone(), question, boundary, events.clone());
                            }
                            Ok(None)
                        }
                        Command::Attach(id) => {
                            // Unfiltered for the same reason as the start-up
                            // subscription: a typed prefix is rewritten to the
                            // full id, and a filter built from the typed text
                            // would drop the identity event and the turn's own
                            // output. `pump` keeps only the answer's session.
                            let next = client.events(None);
                            match sessions::resumed(&client, &id, &socket) {
                                Ok((attached, working_dir)) => {
                                    sessions::follow(&attached, next, &mut session_id, &mut stream);
                                    Ok(Some(Incoming::Attached {
                                        session: Box::new(attached),
                                        working_dir,
                                    }))
                                }
                                Err(error) => Err(error),
                            }
                        }
                        // The daemon resolves the boundary against the source
                        // it is attached to and refuses a stale one before any
                        // session exists, so a refusal leaves `session_id` and
                        // `stream` on the source.
                        Command::Fork(boundary) => {
                            match sessions::forked(&client, &boundary, &mut session_id, &mut stream, &socket) {
                                Ok((attached, working_dir)) => Ok(Some(Incoming::Attached {
                                    session: Box::new(attached),
                                    working_dir,
                                })),
                                Err(error) => Err(error),
                            }
                        }
                        // The report names the session's file only when the
                        // harness is this machine's, which the dial knows.
                        Command::SessionInfo => runtime::session_info(&client, &session_id, dial.local).map(Some),
                        other => serve(&client, &session_id, other),
                    };
                    if served.is_ok()
                        && let Some(text) = sent_text.take()
                        && events
                            .send(Incoming::PromptAccepted {
                                session_id: session_id.clone(),
                                text,
                            })
                            .is_err()
                    {
                        return;
                    }
                    match served {
                        Ok(None) => {}
                        Ok(Some(incoming)) => {
                            // The attach answer carries the model the new
                            // session runs, so the identity event that follows
                            // it names a model already known and costs no
                            // second report.
                            if let Incoming::Attached {
                                session,
                                working_dir: dir,
                            } = &incoming
                            {
                                usage_model = session.model.clone();
                                working_dir = dir.clone();
                            }
                            let incoming = if sets_memory {
                                match incoming {
                                    Incoming::Info(text) => Incoming::MemorySettingsNotice(text),
                                    other => other,
                                }
                            } else {
                                incoming
                            };
                            if events.send(incoming).is_err() {
                                return;
                            }
                            if applies_preset
                                && let Ok(Some(info)) = runtime::read(&client, &session_id)
                                && events.send(info).is_err()
                            {
                                return;
                            }
                            if sets_memory
                                && let Ok(Some(settings)) = daemon_settings::read(&client, &session_id)
                                && events.send(settings).is_err()
                            {
                                return;
                            }
                            // `/session delete`: the session left behind goes
                            // once the client is attached elsewhere, and its
                            // notice follows the new session's own.
                            if let Some(old) = delete_left.take() {
                                sessions::delete_left(dial.clone(), old, events.clone());
                            }
                            // Read against the connection and the id the worker
                            // holds now, never the ones captured before the
                            // request: a create replaced the client, and an
                            // attach moved the id.
                            if resets_session && !report_skills(&events, skills::read(&client, &session_id, false)) {
                                return;
                            }
                            // The package commands belong to the session too:
                            // the new one supplies its own set, so the list is
                            // read against it before the client offers any.
                            if resets_session
                                && !report_package_commands(&events, package_commands::read(&client, &session_id))
                            {
                                return;
                            }
                            if resets_session
                                && (!report_todos(&events, &client, &session_id)
                                    || !report_usage(&events, &client, &session_id))
                            {
                                return;
                            }
                        }
                        Err(error) => {
                            let lost = lost_connection(&error);
                            let message = format!("{description}: {error}");
                            let failure = match sent_text {
                                Some(text) => Incoming::SendFailed { text, message, lost },
                                None if sets_memory => Incoming::MemorySettingsNotice(message),
                                None => Incoming::RequestFailed(message),
                            };
                            if events.send(failure).is_err() {
                                return;
                            }
                        }
                    }
                }
                CommandPoll::Idle => {}
                CommandPoll::Disconnected => return,
            },
        }
    }
}

/// What one pump pass decided for the worker loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Nothing was ready; the caller may block waiting for a command.
    Idle,
    /// At least one event was forwarded, so more may be ready right now.
    Flowing,
    /// The stream failed; [`Incoming::Closed`] has already been sent.
    Closed,
    /// The UI dropped its receiver, so nobody is left to tell.
    UiGone,
}

/// What the client is told when the transport is gone but the stream never
/// reported an error.
const CONNECTION_CLOSED: &str = "the harness connection closed";

/// Forward the events that are already ready, up to [`EVENT_BATCH`].
///
/// One event per pass was the old cost: every pass then waited
/// [`COMMAND_POLL`] on the command queue, so a stream faster than about fifty
/// events a second fell further behind for as long as it lasted, and the SDK's
/// bounded subscription eventually closed with `event_buffer_overflow`. Here
/// the first read may block, which is what keeps an idle client off the CPU,
/// and every read after a hit is a non-blocking poll, so a burst drains at the
/// speed the queue can be written.
///
/// The batch bound is what keeps the pass finite: without it a stream that
/// never pauses would starve the command queue, including the `Cancel` that a
/// user presses during exactly that burst. A stream error is still terminal and
/// still reported as [`Incoming::Closed`].
///
/// A closed connection is not a stream error: the SDK answers `Ok(None)` on a
/// closed stream for ever, so `closed` is asked after every empty read. Without
/// it an idle client would keep saying it is ready and poll a dead channel as
/// fast as the loop goes round.
///
/// The stream is subscribed unfiltered because the daemon rewrites a typed
/// session prefix to the full id: a subscription filtered by what the user typed
/// would drop every event of the session it attached to. The filter therefore
/// lives here, against `session_id`, the id the answer named — borrowed, so an
/// event that is forwarded costs no copy and the check itself allocates
/// nothing.
///
/// `next` is the stream read, generic so the batch can be exercised without a
/// daemon: `Ok(Some(event))` is a frame, `Ok(None)` is a timeout.
fn pump<F, E>(events: &Sender<Incoming>, mut next: F, closed: impl Fn() -> bool, session_id: &str) -> Step
where
    F: FnMut(Duration) -> Result<Option<ApiEvent>, E>,
    E: std::fmt::Display,
{
    let mut timeout = EVENT_POLL;
    let mut forwarded = false;
    for _ in 0..EVENT_BATCH {
        match next(timeout) {
            Ok(Some(event)) => {
                // The read succeeded, so the next one may poll rather than
                // block, whether or not this event is kept.
                timeout = Duration::ZERO;
                if !sessions::belongs(&event, session_id) || matches!(event, ApiEvent::TodoChanged { .. }) {
                    continue;
                }
                if events.send(Incoming::Event(Box::new(event))).is_err() {
                    return Step::UiGone;
                }
                forwarded = true;
            }
            Ok(None) => {
                if closed() {
                    drop(events.send(Incoming::Closed(CONNECTION_CLOSED.to_string())));
                    return Step::Closed;
                }
                break;
            }
            Err(error) => {
                // A dropped receiver means the UI already exited, which is the
                // one case where nobody needs to be told why the stream ended.
                drop(events.send(Incoming::Closed(format!("the event stream ended: {error}"))));
                return Step::Closed;
            }
        }
    }
    if forwarded { Step::Flowing } else { Step::Idle }
}

fn report_todos(events: &Sender<Incoming>, client: &HoronAgentClient, session_id: &str) -> bool {
    if !client.supports("todo_state") || !client.supports(horon_agent_sdk::api::CAPABILITY_LIVE_TODO_V1) {
        return true;
    }
    let incoming = match client.todo_snapshot(session_id) {
        Ok((snapshot, revision)) => Incoming::Todos {
            session_id: session_id.to_owned(),
            items: snapshot.todos,
            revision,
        },
        Err(error) => Incoming::Notice(format!("could not read the todo list: {error}")),
    };
    events.send(incoming).is_ok()
}

/// Send the spending the runtime reported, reporting whether the UI is still
/// listening.
///
/// A harness that does not serve the report is silent rather than warning: the
/// read happens on the client's own behalf, not because the user asked, and a
/// status segment that cannot be filled is no reason to put a line in the
/// transcript. A daemon that answers with a value nobody recorded sends an
/// empty snapshot, which the segment hides.
fn report_usage(events: &Sender<Incoming>, client: &HoronAgentClient, session_id: &str) -> bool {
    match runtime::usage(client, session_id) {
        Some(snapshot) => events.send(Incoming::Usage(snapshot)).is_ok(),
        None => true,
    }
}

/// Send the skill list the client did not ask for, reporting whether the UI is
/// still listening.
///
/// A list read on the client's own behalf is not a command the user gave, so a
/// failure is one notice rather than a refused command: `request_failed` also
/// settles state that belongs to the user's own requests. A harness too old to
/// know the command is silent, which `skills::read` decided by answering `None`.
fn report_skills(events: &Sender<Incoming>, result: Result<Option<Incoming>, Error>) -> bool {
    match result {
        Ok(Some(incoming)) => events.send(incoming).is_ok(),
        Ok(None) => true,
        Err(error) => {
            let notice = Incoming::Notice(format!("could not list the skills: {error}"));
            events.send(notice).is_ok()
        }
    }
}

/// Send the package command list the client reads for itself, reporting whether
/// the UI is still listening.
///
/// A harness without the capability answered `None`, which is a session that
/// supplies no package command rather than a failure. Any other refusal is one
/// notice: the read was the client's own, not a command the user gave, so it
/// must not settle state belonging to their requests.
fn report_package_commands(events: &Sender<Incoming>, result: Result<Option<Incoming>, Error>) -> bool {
    match result {
        Ok(Some(incoming)) => events.send(incoming).is_ok(),
        Ok(None) => true,
        Err(error) => {
            let notice = Incoming::Notice(format!("could not list the package commands: {error}"));
            events.send(notice).is_ok()
        }
    }
}

/// What waiting on the command queue produced.
#[derive(Debug)]
enum CommandPoll {
    Command(Command),
    /// Nothing queued, or the timeout passed with nothing queued.
    Idle,
    /// The UI dropped the sender, so the worker has nothing left to serve.
    Disconnected,
}

/// Take one command, blocking only when the stream is not flowing.
///
/// While events are arriving the check must not sleep, or a burst would still
/// delay a keystroke by the timer; [`pump`]'s batch bound then guarantees the
/// check runs often. When the stream is idle this is where the thread parks,
/// which is why an idle client costs nothing.
fn take_command(commands: &Receiver<Command>, flowing: bool) -> CommandPoll {
    if flowing {
        return match commands.try_recv() {
            Ok(command) => CommandPoll::Command(command),
            Err(mpsc::TryRecvError::Empty) => CommandPoll::Idle,
            Err(mpsc::TryRecvError::Disconnected) => CommandPoll::Disconnected,
        };
    }
    match commands.recv_timeout(COMMAND_POLL) {
        Ok(command) => CommandPoll::Command(command),
        Err(mpsc::RecvTimeoutError::Timeout) => CommandPoll::Idle,
        Err(mpsc::RecvTimeoutError::Disconnected) => CommandPoll::Disconnected,
    }
}

/// Perform one command against the SDK.
///
/// A command that produced something worth reading returns it, so the UI can
/// draw the output. A failure is returned as the SDK error rather than as a
/// sentence: the bridge has to tell "the harness refused this command" apart
/// from "the connection is gone", and only the error kind says which.
///
/// The commands the pickers need carry a structure rather than a line, so they
/// are answered here; the two that change the session are answered by the worker
/// itself, which also moves the connection and the stream they retarget.
fn serve(client: &HoronAgentClient, session_id: &str, command: Command) -> Result<Option<Incoming>, Error> {
    match command {
        Command::Models => {
            // Opening the list is the request to see what the endpoint offers
            // now: a profile that reads its live `/models` catalog only on an
            // explicit refresh would otherwise list just its configured models.
            // The refresh answers with the catalog it built, which is merged
            // into the list so a model the endpoint just reported is offered at
            // once. A daemon that cannot refresh, or an endpoint that did not
            // answer, still lists the catalog it has.
            let refreshed: Vec<String> = match client.runtime_command(
                session_id,
                horon_agent_sdk::api::RuntimeCommand::RefreshModelList,
                Vec::new(),
            ) {
                Ok(output) => runtime::refreshed_models(&output.data),
                Err(_) => Vec::new(),
            };
            let (mut models, current) = client.list_models(session_id)?;
            for model in refreshed {
                if !models.contains(&model) {
                    models.push(model);
                }
            }
            Ok(Some(Incoming::Models { models, current }))
        }
        Command::Sessions { working_dir, archived } => {
            let rows = session_rows(client, session_id, working_dir.as_deref(), archived)?;
            Ok(Some(if archived {
                Incoming::ArchivedSessions(rows)
            } else {
                Incoming::Sessions(rows)
            }))
        }
        Command::Tools => client.list_tools(session_id).map(|tools| Some(Incoming::Tools(tools))),
        Command::CheckSessions(sessions) => Ok(Some(sessions_checked(client, &sessions))),
        // The fork list reads the session's own history once, when the user
        // opens it: the rows are stored message ids, so a boundary that has
        // since left the session's head is refused by the daemon instead of
        // forking the wrong place.
        Command::Forks => {
            let messages = client.get_history(session_id)?;
            Ok(Some(Incoming::Forks(sessions::boundaries(&messages))))
        }
        // `/swarm` shows this session's own children; the rows are narrowed to
        // its lineage before they leave the bridge, so the list cannot name a
        // session outside the swarm it belongs to.
        Command::Swarm => Ok(Some(Incoming::Swarm(swarm::rows(client, session_id)?))),
        // `/skills` asked for this list, so every failure is shown: a harness
        // that does not know the command is an answer the user can act on,
        // unlike the quiet read the client makes for itself.
        Command::Skills { announce } => skills::read(client, session_id, announce),
        // `/jobs` asked for this list, so a harness that does not serve it is
        // an answer rather than a silent skip: the rows are the point of the
        // request.
        Command::BackgroundJobs => jobs::read(client, session_id).map(Some),
        // The report is the harness's own renderer output, so `/export` asks it
        // for the document and only writes the file here.
        Command::Export { path } => export::run(client, session_id, &path).map(|message| Some(Incoming::Info(message))),
        Command::CancelBackgroundTerminal(call_id) => jobs::cancel(client, session_id, &call_id).map(Some),
        // The daemon's allow-listed settings, read when the screen asks. A
        // server too old to answer is a state the screen explains, never an
        // error the worker reports.
        Command::DaemonSettings => daemon_settings::read(client, session_id),
        // The run id is read from the daemon first, so a refusal is the daemon's
        // own sentence rather than the worker's generic failure.
        Command::Retry => Ok(Some(retry::retry(client, session_id).unwrap_or_else(|error| {
            Incoming::RetryRefused(format!("could not continue the failed turn: {error}"))
        }))),
        // The effort is answered here rather than in `apply` because the level
        // on the status line comes from the runtime report, not from the set
        // request: the harness stores the level and answers with the state it
        // now reports.
        Command::Effort(level) => runtime::set(client, session_id, &level),
        // The edit belongs to the session whose list the user saw. A command
        // that outlived an attach is not applied to the session the worker
        // moved to; nothing is guessed about the list the new session holds.
        Command::SetTodoStatus {
            session_id: owner,
            expected_revision,
            id,
            status,
        } => {
            if owner != session_id {
                return Ok(Some(Incoming::Notice(
                    "the session changed before the todo change was sent; nothing was edited".to_string(),
                )));
            }
            let edit = client.set_todo_status(session_id, &expected_revision, &id, &status)?;
            Ok(Some(Incoming::TodoEdit {
                session_id: session_id.to_owned(),
                applied: edit.applied,
                refusal: edit.refusal,
                items: edit.state.todos,
                revision: edit.revision,
                id,
                status,
            }))
        }
        Command::Runtime { command, arguments } => runtime::command(client, session_id, command, arguments),
        // A package command is a request of its own: the answer decides whether
        // the client sends a message (a template) or shows a report (an
        // executable command), so it never travels as a typed line.
        Command::PackageCommand {
            package_id,
            command,
            arguments,
            display,
        } => package_commands::run(client, session_id, &package_id, &command, &arguments, &display).map(Some),
        Command::Stats => runtime::stats(client, session_id).map(Some),
        Command::Resources => runtime::resources(client, session_id).map(Some),
        other => apply(client, session_id, other).map(|message| message.map(Incoming::Info)),
    }
}

/// Perform one command whose result is a line of information.
fn apply(client: &HoronAgentClient, session_id: &str, command: Command) -> Result<Option<String>, Error> {
    match command {
        Command::Text(text, images) => client.send_message(session_id, &text, images, None).map(|_| None),
        Command::Model(name) => client
            .set_model(session_id, &name)
            .map(|()| Some(format!("model set to {name}"))),
        Command::Context(crate::commands::ContextCommand::Clear) => client
            .clear(session_id)
            .map(|()| Some("model context cleared; previous conversation remains in saved history".to_owned())),
        Command::Context(crate::commands::ContextCommand::Compact) => {
            client.compact_handoff(session_id).map(|outcome| {
                let message = match outcome {
                    HandoffCompaction::Committed { covered } => {
                        format!("model context compacted: summarized {covered} messages")
                    }
                    HandoffCompaction::NothingToCover => {
                        "model context unchanged: there is nothing to compact".to_owned()
                    }
                    HandoffCompaction::ProviderError { detail } => {
                        format!("model context unchanged: compaction failed: {detail}")
                    }
                    HandoffCompaction::Cancelled => "model context unchanged: compaction was cancelled".to_owned(),
                };
                Some(message)
            })
        }
        Command::InitialTitle {
            session_id: owner,
            title,
        } => {
            if owner == session_id {
                client.notify(ApiRequest::SetInitialTitle {
                    session_id: owner,
                    title,
                })?;
            }
            Ok(None)
        }
        Command::Rename(title) => client.rename_session(session_id, Some(title)).map(|()| None),
        Command::Archive { session_id, archived } => {
            if archived {
                client.archive_session(&session_id)?;
                Ok(Some("session archived; open /archived to restore it".to_owned()))
            } else {
                client.restore_session(&session_id)?;
                Ok(Some("session restored".to_owned()))
            }
        }
        // Answered before they reach this point: they carry a structure rather
        // than a line. The attach retargets the connection the worker holds and
        // a create replaces it, so neither can produce a line here.
        Command::Effort(_)
        | Command::Models
        | Command::Sessions { .. }
        | Command::Tools
        | Command::Forks
        | Command::CheckSessions(_)
        | Command::Swarm
        | Command::Skills { .. }
        | Command::BackgroundJobs
        | Command::Export { .. }
        | Command::CancelBackgroundTerminal(_)
        | Command::DaemonSettings
        | Command::Retry
        | Command::Steer { .. }
        | Command::Withdraw { .. }
        | Command::SetTodoStatus { .. }
        | Command::Runtime { .. }
        | Command::PackageCommand { .. }
        | Command::Stats
        | Command::Resources
        | Command::SessionInfo
        | Command::NewSession { .. }
        | Command::Attach(_)
        | Command::SideQuestion { .. }
        | Command::Fork(_) => Ok(None),
        Command::Cancel => client.cancel(session_id).map(|()| None),
        Command::Approval {
            request_id,
            approved,
            always,
        } => {
            let decision = match (approved, always) {
                (true, true) => PermissionDecision::AllowAlways,
                (true, false) => PermissionDecision::Allow,
                (false, _) => PermissionDecision::Deny,
            };
            client
                .respond_to_permission(session_id, &request_id, decision)
                .map(|()| None)
        }
        Command::Ask { ask_id, answers } => client.respond_to_ask(session_id, &ask_id, answers).map(|()| None),
    }
}

/// The typed report a runtime command answers with, when it carries one.
///
/// `/context` is the only command that sends a breakdown today. A payload
/// without the numbers (a daemon older than the field) yields `None`, and the
/// caller shows the message the command sent instead of an empty panel.
fn context_report(command: RuntimeCommand, data: &serde_json::Value) -> Option<ContextReport> {
    match command {
        RuntimeCommand::Context => ContextReport::from_data(data),
        _ => None,
    }
}

/// How much of a derived label a row keeps.
const LABEL_CHARS: usize = 80;

fn picker_sessions(sessions: &mut Vec<SessionInfo>, working_dir: Option<&str>, archived: bool) {
    // A swarm coordinator also has a status. Older bridges only identify workers by their owner.
    sessions.retain(|session| {
        session.archived == archived
            && (archived || (!session.has_parent && session.parent_session_id.is_none()))
            && in_directory(session, working_dir)
    });
    sessions.sort_by_key(|session| std::cmp::Reverse(activity(session)));
}

/// Read each visible session once for both its fallback label and preview.
fn session_rows(
    client: &HoronAgentClient,
    current: &str,
    working_dir: Option<&str>,
    archived: bool,
) -> Result<Vec<SessionRow>, Error> {
    let mut sessions = if archived {
        match client
            .request(ApiRequest::ListSessions {
                include_archived: true,
                limit: None,
            })?
            .event
        {
            ApiEvent::Sessions { sessions } => sessions,
            ApiEvent::Error { code, message, details } => {
                return Err(Error::new(ErrorKind::Harness(code), message).with_details(details));
            }
            _ => {
                return Err(Error::new(
                    ErrorKind::UnexpectedReply,
                    "the daemon did not return a session list",
                ));
            }
        }
    } else {
        client.list_sessions()?
    };
    picker_sessions(&mut sessions, working_dir, archived);
    let mut rows = Vec::with_capacity(sessions.len());
    for session in &sessions {
        let messages = sessions::peek(client, &session.session_id);
        let label = match title_of(session) {
            Some(title) => title,
            None => match sessions::first_user_text(&messages) {
                Some(line) => line,
                None => session.session_id.clone(),
            },
        };
        rows.push(SessionRow {
            id: session.session_id.clone(),
            label,
            detail: detail(session),
            current: session.session_id == current,
            preview: sessions::preview(session, &messages),
        });
    }
    Ok(rows)
}

/// What one existence probe found.
enum Probe {
    /// The session still has a readable conversation or a stored event log.
    Exists,
    /// The session is gone: nothing readable and no event log either.
    Gone,
    /// The harness could not answer, so the notes must stay.
    Unverified,
}

/// Which of `sessions` the harness no longer stores.
///
/// Archiving is reversible, so an archived session is kept. The tail read is
/// asked first because it serves a single-file record from an earlier release
/// as well as a current folder; an empty tail is then checked against the event
/// log, which a current session always has and a deleted one loses. A harness
/// too old for either answer counts as unverified rather than gone, so a
/// missing capability can never delete notes.
fn sessions_checked(client: &HoronAgentClient, sessions: &[String]) -> Incoming {
    let mut gone = Vec::new();
    let mut unverified = 0;
    for session in sessions {
        match probe_session(client, session) {
            Probe::Exists => {}
            Probe::Gone => gone.push(session.clone()),
            Probe::Unverified => unverified += 1,
        }
    }
    Incoming::SessionsChecked { gone, unverified }
}

/// Whether one session is still stored.
///
/// `peek_session` answers without attaching and reads a single-file record from
/// an earlier release too, but it cannot tell "no such session" from "no
/// conversation": both are an empty tail. The history page can tell them apart,
/// because a stored session has an event log and a deleted one does not.
fn probe_session(client: &HoronAgentClient, session: &str) -> Probe {
    match client.peek_session(session, Some(1)) {
        Ok(messages) if !messages.is_empty() => Probe::Exists,
        Ok(_) => match client.get_history_page(session, None, None, Some(1)) {
            Ok(_) => Probe::Exists,
            Err(error) if matches!(&error.kind, ErrorKind::UnknownSession { .. }) => Probe::Gone,
            Err(_) => Probe::Unverified,
        },
        // The tail read answers an unknown id with an empty history rather
        // than an error, but a harness that does report one still means gone.
        // (A single-file record from an earlier release is read above, so the
        // difference never hides a session that can still be resumed.)
        Err(error) if matches!(&error.kind, ErrorKind::UnknownSession { .. }) => Probe::Gone,
        Err(_) => Probe::Unverified,
    }
}

/// The second column of a session row: when it was last written, or what it is
/// doing when it has no timestamp.
pub(super) fn detail(session: &SessionInfo) -> String {
    match activity(session).and_then(moment) {
        Some(time) => time,
        None => session.status.clone(),
    }
}

/// When a session last changed, for the newest-first order.
fn activity(session: &SessionInfo) -> Option<i64> {
    session.updated_at_ms.or(session.last_active_at_ms)
}

/// A stored millisecond timestamp as the local date and time.
///
/// Milliseconds need no leap-second fix: a stored leap keeps them on `:59`.
fn moment(ms: i64) -> Option<String> {
    let Ok(at) = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000) else {
        // Out of the calendar the clock can name: no time, as the old lookup did.
        return None;
    };
    // The offset is read for that instant in the active timezone, so a past
    // daylight-saving period keeps its own wall clock.
    let tz = horon_agent_tool_types::active_timezone();
    let local = at.to_offset(tz.offset_at(at));
    let (month, day, hour, minute) = (u8::from(local.month()), local.day(), local.hour(), local.minute());
    Some(format!("{month:02}-{day:02} {hour:02}:{minute:02}"))
}

/// Whether a session belongs to the directory the client is working in.
///
/// A record that does not name its directory cannot be placed in another one,
/// so it is listed rather than hidden. The comparison goes through the
/// filesystem because the stored path is resolved while the client may have
/// started in a symlinked one.
fn in_directory(session: &SessionInfo, working_dir: Option<&str>) -> bool {
    let Some(wanted) = working_dir else {
        return true;
    };
    match session.working_dir.as_deref() {
        None => true,
        Some(dir) => same_path(dir, wanted),
    }
}

/// Whether two paths name one directory.
fn same_path(left: &str, right: &str) -> bool {
    if left == right {
        return true;
    }
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

/// The title a row shows, when the record has one worth showing.
fn title_of(session: &SessionInfo) -> Option<String> {
    let title = session
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())?;
    Some(cut(title))
}

/// A label cut to what a row can carry.
pub(super) fn cut(text: &str) -> String {
    text.chars().take(LABEL_CHARS).collect()
}

/// Whether the failure means the connection itself is gone.
///
/// A refused message leaves the session usable; a closed socket does not, and
/// the client has to know the difference to stop saying it can still send.
fn lost_connection(error: &Error) -> bool {
    matches!(
        error.kind,
        ErrorKind::Disconnected | ErrorKind::Transport | ErrorKind::ConnectFailed { .. }
    )
}

/// The socket path the client would use with no `--socket`.
pub fn default_socket() -> PathBuf {
    horon_agent_sdk::api::api_socket_path()
}

#[cfg(test)]
mod tests;
