//! The session flows of the bridge: creating one, attaching to one, and the
//! rows and previews the session list shows.
//!
//! These sit beside the worker loop rather than inside it for one reason: the
//! loop is about staying responsive, while everything here is one request in,
//! one answer out. None of it touches the UI queue, so a caller only has to
//! decide what a failure means for the client.

use std::path::{Path, PathBuf};
use std::time::Duration;

use horon_agent_sdk::api::ApiEvent;
use horon_agent_sdk::{ConnectOptions, Error, ErrorKind, EventStream, HistoryMessage, HoronAgentClient, SessionInfo};

use super::{AttachedSession, ForkRow, Incoming, cut, detail, runtime};

/// What to tell the user when the first connection fails.
pub(super) fn explain_connect(error: &Error, socket: &Path) -> String {
    match &error.kind {
        ErrorKind::ConnectFailed { path, cause } => {
            let where_ = path.as_deref().unwrap_or(socket).display();
            format!("no harness answered at {where_}. Start the daemon (horon-agent serve) and try again. {cause}")
        }
        ErrorKind::UnsupportedVersion {
            client_major,
            server_major,
            ..
        } => match server_major {
            Some(server) => format!(
                "this UI speaks protocol v{client_major} but the running daemon speaks v{server}. \
                 Update the daemon and the UI to the same release."
            ),
            None => format!("the daemon did not complete the v{client_major} handshake. Restart it and try again."),
        },
        _ => format!("cannot reach the harness: {error}"),
    }
}

type InitialAttach = Option<(AttachedSession, Option<String>)>;

pub(super) struct InitialOpenError(String);

impl From<InitialOpenError> for String {
    fn from(error: InitialOpenError) -> Self {
        error.0
    }
}

pub(super) fn open_initial(
    client: &HoronAgentClient,
    attach: Option<&str>,
    working_dir: Option<&str>,
    socket: &str,
) -> Result<(SessionInfo, InitialAttach), InitialOpenError> {
    match attach {
        Some(session_id) => {
            let session = client
                .attach_session(session_id)
                .map_err(|error| InitialOpenError(explain_attach(&error, session_id)))?;
            let (model, effort) = runtime::identity(client, &session.session_id);
            let history = conversation(client, &session.session_id);
            let attached_dir = session_directory(&session);
            let attached = described(session.clone(), history, model, effort, socket);
            Ok((session, Some((attached, attached_dir))))
        }
        None => Ok((
            client
                .create_session(working_dir.map(str::to_owned))
                .map_err(|error| InitialOpenError(format!("the harness refused a new session: {error}")))?,
            None,
        )),
    }
}

fn explain_attach(error: &Error, session_id: &str) -> String {
    match &error.kind {
        ErrorKind::UnknownSession { session_id } => {
            format!("the harness does not have session {session_id}. Check the id, or start a new session.")
        }
        _ => format!("the harness refused to attach to {session_id}: {error}"),
    }
}

/// How to reach the harness, kept after the first connection took the options.
///
/// One connection gets one session from its first create: the daemon answers a
/// second create on a connection with the session it already has
/// (`crates/harness-api-server/src/translate.rs`, the `create_session |
/// attach_session` arm). A new session therefore needs a connection of its own,
/// and dialling it needs the settings the first connection consumed.
///
/// Cloned for the side-question thread, which opens a second connection while
/// the worker keeps the first: both need the same endpoint and client identity.
#[derive(Clone)]
pub(super) struct Dial {
    socket_path: Option<PathBuf>,
    client_name: String,
    request_timeout: Option<Duration>,
    ensure_runtime: bool,
    supports_user_response: bool,
    supports_ask_requests: bool,
    supports_permission_requests: bool,
    a2ui: Option<horon_agent_sdk::A2uiSessionCapabilities>,
    /// The endpoint is this user's own daemon: no explicit socket and no
    /// `HORON_AGENT_API_SOCKET` override, so the default resolution reaches
    /// the daemon `ensure_runtime` starts on this machine. An explicit or
    /// forwarded socket may speak for a harness on another machine, whose
    /// session paths are not this machine's.
    pub(super) local: bool,
}

impl Dial {
    /// The settings a connection was made with.
    pub(super) fn of(options: &ConnectOptions) -> Self {
        Self {
            socket_path: options.socket_path.clone(),
            client_name: options.client_name.clone(),
            request_timeout: options.request_timeout,
            ensure_runtime: options.ensure_runtime,
            supports_user_response: options.supports_user_response,
            supports_ask_requests: options.supports_ask_requests,
            supports_permission_requests: options.supports_permission_requests,
            a2ui: options.a2ui.clone(),
            local: options.socket_path.is_none() && std::env::var_os("HORON_AGENT_API_SOCKET").is_none(),
        }
    }

    /// Options for one more connection to the same harness.
    pub(super) fn options(&self) -> ConnectOptions {
        ConnectOptions {
            socket_path: self.socket_path.clone(),
            client_name: self.client_name.clone(),
            request_timeout: self.request_timeout,
            ensure_runtime: self.ensure_runtime,
            supports_user_response: self.supports_user_response,
            supports_ask_requests: self.supports_ask_requests,
            supports_permission_requests: self.supports_permission_requests,
            a2ui: self.a2ui.clone(),
        }
    }

    /// Options for a connection that only dials, and never starts a runtime.
    ///
    /// A reconnect uses it while a reload hands the socket over: starting a
    /// second daemon then would race the one the old process is exec'ing into.
    pub(super) fn dial_only(&self) -> ConnectOptions {
        ConnectOptions {
            ensure_runtime: false,
            ..self.options()
        }
    }

    /// Whether the local runtime is observably dead (no listener, no held
    /// instance lock, and no active daemon reload), so reconnect can launch it
    /// without waiting out the full reload window.
    ///
    /// Explicit `--socket` or `HORON_AGENT_API_SOCKET` endpoints (`!self.local`)
    /// may be SSH-forwarded to another machine whose locks and reload markers
    /// are not local, so they preserve the full dial-only reload window.
    pub(super) fn runtime_is_dead(&self) -> bool {
        self.local && self.ensure_runtime && horon_agent_sdk::local_runtime_dead(self.socket_path.as_deref())
    }
}

/// How many stored messages are read to find a label and a preview.
///
/// Enough to cover the six a preview shows plus the first message a label is
/// derived from, which are the two ends of a short conversation; a session
/// whose record never filled in a title is labelled from these same messages,
/// so the list costs one read per row either way.
const PEEK_MESSAGES: u32 = 20;

/// How many stored messages one preview carries.
const PREVIEW_MESSAGES: usize = 6;

/// Longest preview line, in characters.
const PREVIEW_CHARS: usize = 200;

/// What a preview's first line says when the session never named a directory.
const NO_DIRECTORY: &str = "(no directory)";

/// The tag the daemon wraps the context it injects in.
///
/// Those messages are stored under the user role, so a label or a preview that
/// read them would name a conversation after a system block the user never
/// wrote.
const INJECTED: &str = "<system-reminder>";

/// Create a session on a connection of its own and read it back.
///
/// The new client and the stream it follows come back with the answer because
/// the worker has to move to both: the create is what gives a connection its
/// session, so the session cannot be created on the connection the client is
/// already using. The caller drops the old client, which closes the old
/// connection; the session that connection served stays stored and resumable,
/// which is what `/switch` back relies on.
///
/// The stream is subscribed before the request, and unfiltered. The daemon
/// answers a create with a catalog probe, and that answer is the only
/// `ModelInfo` (provider, model, reasoning effort) the new session ever gets; a
/// stream opened afterwards would drop it and the status line would stay blank.
/// Unfiltered is right because this connection serves exactly the one session it
/// creates, and because the id it will have is not known until the create
/// answers.
///
/// The history is empty rather than read: a session the daemon just created has
/// stored no messages, and a history read would answer the same thing for one
/// request more. The directory the daemon reports for it comes back with it.
pub(super) fn created(
    dial: &Dial,
    working_dir: Option<&str>,
    socket: &str,
) -> Result<(HoronAgentClient, EventStream, AttachedSession, Option<String>), Error> {
    let client = HoronAgentClient::connect(dial.options())?;
    let stream = client.events(None);
    let session = client.create_session(working_dir.map(str::to_owned))?;
    let (model, effort) = runtime::identity(&client, &session.session_id);
    let directory = session_directory(&session);
    Ok((
        client,
        stream,
        described(session, Vec::new(), model, effort, socket),
        directory,
    ))
}

/// Attach to a session and read back what the client has to show for it.
///
/// The stored conversation is read after the attach, so it is the one the
/// connection now follows. The directory the session reports comes back beside
/// it, for the client to adopt as the folder a draft's paths are relative to.
pub(super) fn resumed(
    client: &HoronAgentClient,
    session_id: &str,
    socket: &str,
) -> Result<(AttachedSession, Option<String>), Error> {
    let session = client.attach_session(session_id)?;
    // From here the connection already follows `session`, so a read that fails
    // cannot be the answer's failure: the caller moves the worker with
    // `follow` only once this returns, and an error would leave it filtering
    // events and naming requests with the session the daemon just left. The
    // conversation shows what the tail holds, or empty, instead.
    let history = conversation(client, &session.session_id);
    let (model, effort) = runtime::identity(client, &session.session_id);
    let directory = session_directory(&session);
    Ok((described(session, history, model, effort, socket), directory))
}

/// The whole stored conversation of a session being opened, for the screen.
///
/// `horon --resume <id>` (a `--session` start) and `/resume <id>` both show
/// every stored message. The full read serves a current session; a
/// single-file record from an earlier release, or a daemon without the
/// history capability, answers it empty or not at all, and then the newest
/// messages the tail holds are shown rather than an empty conversation. A read
/// that fails is never the attach's failure: the attach already moved the
/// connection to this session.
pub(super) fn conversation(client: &HoronAgentClient, session_id: &str) -> Vec<HistoryMessage> {
    messages(client.get_history(session_id), || {
        Ok::<_, Error>(peek(client, session_id))
    })
}

/// Move the worker to the session a change answered with.
///
/// The id and the stream always move together: a send, a cancel or an answer
/// names the session the connection follows, and the events of the session just
/// left must stop arriving for it. `next` is the stream the caller subscribed
/// before the request left, which is what catches the identity event the daemon
/// publishes while the request is in flight; the id comes from the answer, not
/// from the request, because the daemon's record is the one that counts.
///
/// Generic over the stream so the move can be exercised without a daemon.
pub(super) fn follow<S>(attached: &AttachedSession, next: S, session_id: &mut String, stream: &mut S) {
    *stream = next;
    *session_id = attached.session_id.clone();
}

/// Delete the session `/session delete` left, once the client is attached to
/// the new one, and report how it went on `events`.
///
/// The daemon keeps a session its client just left open for a reconnect grace
/// (thirty seconds by default) and refuses a delete as open until it ends, so
/// the refusal is retried across that window. The work runs on its own thread
/// and connection: the bridge keeps answering the new session meanwhile, and a
/// request the daemon holds does not stall it. A session that never stored a
/// message has no record to remove, which the daemon reports as an unknown
/// session: that is the state a delete asks for, so it counts as done.
pub(super) fn delete_left(dial: Dial, old: String, events: crate::wake::Waking<Incoming>) {
    const RETRY: Duration = Duration::from_millis(500);
    const WINDOW: Duration = Duration::from_secs(40);
    std::thread::spawn(move || {
        let started = std::time::Instant::now();
        let outcome = loop {
            let attempt = HoronAgentClient::connect(dial.options()).and_then(|client| client.delete_session(&old));
            match attempt {
                Ok(()) => break Incoming::Info(format!("Session deleted: {old}")),
                Err(error) if matches!(error.kind, ErrorKind::UnknownSession { .. }) => {
                    break Incoming::Info(format!("Session deleted: {old} (it had stored nothing)"));
                }
                Err(error) if started.elapsed() < WINDOW && error.to_string().contains("session is open") => {
                    std::thread::sleep(RETRY);
                }
                Err(error) => {
                    break Incoming::RequestFailed(format!(
                        "started a new session, but could not delete {old}: {error}"
                    ));
                }
            }
        };
        drop(events.send(outcome));
    });
}

/// Tell the daemon that the client showed these provider switches, which it
/// repeats on every attach until then. An answer that fails costs one repeated
/// line.
pub(super) fn ack_failovers(client: &HoronAgentClient, switched: Vec<ApiEvent>, session_id: &str) {
    for event in switched {
        if let ApiEvent::FailoverSwitched {
            session_id: owner,
            chain_id,
            from,
            to,
            attempt,
            ..
        } = event
            && owner == session_id
        {
            drop(client.ack_failover(&owner, &chain_id, &from, &to, attempt));
        }
    }
}

/// The session an event belongs to, when it names one.
///
/// Exhaustive on purpose, with no `_` arm: a variant added to the protocol later
/// has to be classified here, instead of being forwarded to the wrong session or
/// dropped by a wildcard nobody revisits.
pub(super) fn session_of(event: &ApiEvent) -> Option<&str> {
    use ApiEvent::*;
    match event {
        RuntimeCommandResult { session_id, .. }
        | History { session_id, .. }
        | TextDelta { session_id, .. }
        | TextDone { session_id, .. }
        | TextReplace { session_id, .. }
        | ReasoningDelta { session_id, .. }
        | ReasoningDone { session_id, .. }
        | Tools { session_id, .. }
        | ToolCall { session_id, .. }
        | ToolStart { session_id, .. }
        | ToolInputDelta { session_id, .. }
        | ToolExec { session_id, .. }
        | ToolDone { session_id, .. }
        | SidePaneImages { session_id, .. }
        | ToolArgsRepaired { session_id, .. }
        | TokenUsage { session_id, .. }
        | KvCacheMiss { session_id, .. }
        | TurnStopped { session_id, .. }
        | TurnDone { session_id, .. }
        | SoftInterruptInjected { session_id, .. }
        | WakeRequested { session_id, .. }
        | BackgroundProgress { session_id, .. }
        | BackgroundOutput { session_id, .. }
        | MessageAccepted { session_id }
        | PermissionRequest { session_id, .. }
        | ApprovalPending { session_id, .. }
        | ApprovalResolved { session_id, .. }
        | FailoverSwitched { session_id, .. }
        | RunNeedsHumanResume { session_id, .. }
        | AskRequested { session_id, .. }
        | SessionRecovery { session_id, .. }
        | SessionStatus { session_id, .. }
        | ConnectionPhase { session_id, .. }
        | ModelInfo { session_id, .. }
        | Models { session_id, .. }
        | RuntimeInfo { session_id, .. }
        | FileContent { session_id, .. }
        | Files { session_id, .. }
        | TextMatches { session_id, .. }
        | FileStatus { session_id, .. }
        | TodoState { session_id, .. }
        | TodoEditResult { session_id, .. }
        | TodoChanged { session_id }
        | Artifacts { session_id, .. }
        | Compacted { session_id, .. }
        | SessionRenamed { session_id, .. }
        | SessionHeads { session_id, .. }
        | SessionHistoryPage { session_id, .. }
        | SessionMarkdown { session_id, .. }
        | SessionHtml { session_id, .. }
        | SessionEventPage { session_id, .. }
        | SessionImportResult { session_id, .. }
        | SessionBlobChunk { session_id, .. }
        | SessionBlobStatus { session_id, .. }
        | SessionRecordBlobStatus { session_id, .. }
        | RuntimeState { session_id, .. }
        | ControlReceipt { session_id, .. }
        | SnapshotMarker { session_id, .. }
        | Snapshot { session_id, .. }
        | CancelTurnResult { session_id, .. }
        | ToolCallCancelResult { session_id, .. }
        | BackgroundWorkList { session_id, .. }
        | MessageModes { session_id, .. }
        | EffectiveSettings { session_id, .. }
        | A2uiEnvelope { session_id, .. } => Some(session_id.as_str()),
        Attached { session } | SessionForked { session } => Some(session.session_id.as_str()),
        // A report narrowed to one session names it; a full report names none,
        // so it belongs to the connection rather than to a conversation.
        UsageReport { session_id, .. } => session_id.as_deref(),
        HelloOk { .. }
        // Qualified because the prelude's `Result::Ok` has the same name; the
        // rest of the arm list comes from the import above.
        | ApiEvent::Ok
        | Error { .. }
        | PackageControl { .. }
        | Sessions { .. }
        | Pong
        | DegradationReceipts(_)
        | SoftInterruptsCancelled { .. }
        | BackgroundToolResult { .. }
        | ApprovalAck { .. }
        | FailoverAck { .. }
        | CredentialUpdated { .. }
        | SessionSearchResults { .. }
        | Unknown => None,
    }
}

/// Whether an event of the connection belongs to the session the worker follows.
///
/// An event that names no session — an error, a handshake, a session list — is
/// about the connection and is always forwarded.
pub(super) fn belongs(event: &ApiEvent, session_id: &str) -> bool {
    session_of(event).is_none_or(|named| named == session_id)
}

/// A session the bridge moved to, in the shape the client shows.
pub(super) fn described(
    session: SessionInfo,
    history: Vec<HistoryMessage>,
    model: Option<String>,
    effort: Option<String>,
    socket: &str,
) -> AttachedSession {
    let title = session
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_string);
    AttachedSession {
        description: format!("{socket} · {}", session.session_id),
        session_id: session.session_id,
        status: session.status,
        model,
        effort,
        history,
        title,
    }
}

/// The directory the harness reports for a session, trimmed.
///
/// It travels beside the attached session rather than inside it, so the record
/// the client shows stays the session's own report, and the directory is
/// applied where the switch answer is received.
pub(super) fn session_directory(session: &SessionInfo) -> Option<String> {
    session
        .working_dir
        .as_deref()
        .map(str::trim)
        .filter(|directory| !directory.is_empty())
        .map(str::to_string)
}

/// The stored messages of a session, newest last, or none when nothing answers.
///
/// Two reads exist because the daemon stores two shapes. A current session is a
/// folder whose conversation only the history page reports, while a single-file
/// record written by an earlier release and a daemon without the
/// `session_history_cursor_v1` capability are only reachable through the tail
/// (`peek_session`). The page is asked first, and the tail answers when the page
/// fails or is empty; a session neither read can answer shows its title, or its
/// id when it has none, and a head-only preview.
pub(super) fn peek(client: &HoronAgentClient, session_id: &str) -> Vec<HistoryMessage> {
    let page = client
        .get_history_page(session_id, None, None, Some(PEEK_MESSAGES))
        .map(|page| page.messages);
    messages(page, || client.peek_session(session_id, Some(PEEK_MESSAGES)))
}

/// The newest stored messages, preferring the history page.
///
/// Split from the two requests so the order can be exercised without a daemon:
/// `tail` is asked only when the page failed or held no message, and each error
/// is spent in the one place that can use the other read rather than dropped.
pub(super) fn messages<P, T, F>(page: Result<Vec<HistoryMessage>, P>, tail: F) -> Vec<HistoryMessage>
where
    F: FnOnce() -> Result<Vec<HistoryMessage>, T>,
{
    if let Ok(messages) = page
        && !messages.is_empty()
    {
        return messages;
    }
    let Ok(messages) = tail() else {
        return Vec::new();
    };
    messages
}

/// Strip leading and trailing harness-injected `<system-reminder>...</system-reminder>`
/// blocks from a stored user message, returning `None` when nothing visible remains.
pub(crate) fn strip_user_system_reminders(text: &str) -> Option<&str> {
    if !text.contains(INJECTED) {
        return (!text.trim().is_empty()).then_some(text);
    }
    let mut rest = text.trim();
    while let Some(after_open) = rest.strip_prefix(INJECTED) {
        let end = after_open.find("</system-reminder>")?;
        rest = after_open[end + "</system-reminder>".len()..].trim_start();
    }
    while let Some(before_close) = rest.strip_suffix("</system-reminder>") {
        let Some(open) = before_close.rfind(INJECTED) else {
            break;
        };
        if before_close[open + INJECTED.len()..].contains("</system-reminder>") {
            break;
        }
        let prefix = &before_close[..open];
        if !prefix.is_empty() && !prefix.ends_with('\n') {
            break;
        }
        rest = prefix.trim_end();
    }
    (!rest.is_empty()).then_some(rest)
}

/// What the user said first in a session, from the messages already read.
pub(super) fn first_user_text(messages: &[HistoryMessage]) -> Option<String> {
    messages
        .iter()
        .filter(|message| message.role == "user")
        .filter_map(|message| strip_user_system_reminders(&message.content))
        .find_map(|content| content.lines().map(str::trim).find(|line| !line.is_empty()).map(cut))
}

/// The recorded boundaries of one conversation, newest first.
///
/// A boundary is a user message the daemon stored with an id: forking from it
/// keeps every message recorded before it and leaves the message itself for the
/// branch to replace. Injected context rows are not boundaries, because the
/// user never wrote them and could not have chosen to branch there.
pub(super) fn boundaries(messages: &[HistoryMessage]) -> Vec<ForkRow> {
    let mut rows = Vec::new();
    let mut ordinal = 0usize;
    for (kept, message) in messages.iter().enumerate() {
        if message.role != "user" {
            continue;
        }
        let Some(visible) = strip_user_system_reminders(&message.content) else {
            continue;
        };
        let Some(boundary) = message.message_id.clone() else {
            // A daemon that never negotiated stored ids cannot name a stable
            // boundary; an index here would fork the wrong message after an
            // edit, so it is skipped rather than guessed.
            continue;
        };
        ordinal += 1;
        let text = single_line(visible);
        let label = if text.is_empty() {
            "(message with no text)".to_string()
        } else {
            cut(&text)
        };
        rows.push(ForkRow {
            boundary,
            label,
            detail: format!("#{ordinal}"),
            message_text: text,
            kept,
        });
    }
    rows.reverse();
    rows
}

/// Fork off a recorded boundary and follow the child.
///
/// The boundary is resolved by the daemon against the source's selected head,
/// so a stale row is refused before anything moves: the worker stays on the
/// source and the caller shows the refusal. Once the fork lands, the child is
/// attached on the same connection and the caller's id and stream move with
/// it. A fork the daemon accepted but could not attach is reported with the
/// branch id, because the branch is persisted and `/switch` can still open it.
pub(super) fn forked(
    client: &HoronAgentClient,
    boundary: &str,
    session_id: &mut String,
    stream: &mut EventStream,
    socket: &str,
) -> Result<(AttachedSession, Option<String>), Error> {
    let branch = client.fork_session_at(session_id.as_str(), boundary)?;
    let next = client.events(None);
    match resumed(client, &branch.session_id, socket) {
        Ok((attached, directory)) => {
            follow(&attached, next, session_id, stream);
            Ok((attached, directory))
        }
        Err(error) => Err(Error::new(
            error.kind.clone(),
            format!(
                "branch {} was created but could not be opened: {}",
                branch.session_id, error.message
            ),
        )),
    }
}

/// The newest thing the assistant said in a stored conversation, on one line.
///
/// A worker is asked to close its turn with a short final response after it
/// reports completion, so this is the summary a client can show for it: the
/// structured completion report is recorded on the swarm member and reaches no
/// client API. The answer field is preferred when the row names one, because a
/// raw stored row can carry reasoning and answer as one string.
pub(super) fn last_assistant_text(messages: &[HistoryMessage]) -> Option<String> {
    messages
        .iter()
        .rev()
        .filter(|message| message.role == "assistant")
        .map(|message| message.answer.as_deref().unwrap_or(&message.content))
        .map(single_line)
        .find(|line| !line.is_empty())
}

/// The lines the picker shows for one session.
///
/// The first line names the directory and the last write, because a row's
/// second column is a time alone: two sessions in different projects can carry
/// the same clock reading. The rest is the conversation's own last words, which
/// is what tells one session from another when the titles are similar.
pub(super) fn preview(session: &SessionInfo, messages: &[HistoryMessage]) -> Vec<String> {
    let directory = session.working_dir.as_deref().unwrap_or(NO_DIRECTORY);
    let mut lines = Vec::with_capacity(PREVIEW_MESSAGES + 1);
    lines.push(format!("{directory} · {}", detail(session)));
    // The newest messages, oldest first: the tail of a conversation says what
    // it was about, and the head is already in the label.
    let mut body: Vec<String> = messages
        .iter()
        .rev()
        .filter_map(turn_line)
        .take(PREVIEW_MESSAGES)
        .collect();
    body.reverse();
    lines.extend(body);
    lines
}

/// One stored message as a preview line, for the two roles a reader speaks in.
fn turn_line(message: &HistoryMessage) -> Option<String> {
    let (who, raw) = match message.role.as_str() {
        "user" => ("you", strip_user_system_reminders(&message.content)?),
        "assistant" => ("assistant", message.content.as_str()),
        _ => return None,
    };
    let text = single_line(raw);
    if text.is_empty() {
        return None;
    }
    Some(format!("{who}: {text}"))
}

/// One line of a stored message, cut to what a preview can show.
///
/// A stored message may hold a whole file's worth of lines and escape
/// sequences, and a preview that carried them would be drawn as a paragraph
/// the list never planned for. The cut counts characters rather than bytes, so
/// a line that is three bytes a character does not end in half of one.
fn single_line(text: &str) -> String {
    let stripped = crate::look::strip_ansi_escapes(text);
    // At most four bytes per kept character, and one space between words.
    let mut line = String::with_capacity(stripped.len().min(PREVIEW_CHARS * 5));
    let mut kept = 0;
    let mut gap = false;
    for character in stripped.chars() {
        if character.is_control() || character.is_whitespace() {
            gap = true;
            continue;
        }
        if kept == PREVIEW_CHARS {
            break;
        }
        if gap && kept > 0 {
            line.push(' ');
        }
        gap = false;
        line.push(character);
        kept += 1;
    }
    line
}

#[cfg(test)]
mod preview_tests {
    use super::{HistoryMessage, boundaries, single_line};

    #[test]
    fn session_preview_single_line_strips_ansi_escapes_and_collapses_newlines() {
        assert_eq!(
            single_line("\x1b[32m초록한글\x1b[0m\n\x1b]0;spoof\x07둘째줄"),
            "초록한글 둘째줄"
        );
        let msg = |id: &str, content: &str| HistoryMessage {
            role: "user".to_string(),
            content: content.to_string(),
            response_stats: None,
            answer: None,
            message_id: Some(id.to_string()),
            tool: None,
        };
        let rows = boundaries(&[
            msg("m0", "<system-reminder>\n# Session Context\n</system-reminder>"),
            msg(
                "m1",
                "분기 경계 질문\n\n<system-reminder>\nSWARM COMPLETION REPORT REQUIRED\n</system-reminder>",
            ),
        ]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].boundary, "m1");
        assert_eq!(rows[0].label, "분기 경계 질문");
    }
}
