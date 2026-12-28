"""Wire types for the horon-agent harness API (protocol v1).

Mirrors ``crates/harness-api`` exactly: request tags live under ``req``, event
tags under ``ev``, and every frame carries ``v``. Keep this module in sync with
the Rust enums; the parity test in ``tests/test_protocol_parity.py`` fails when
the tag sets drift apart from ``packages/sdk/typescript/src/protocol.ts``, and the Rust
suite checks the TypeScript mirror against the enums.

Frames are plain dictionaries on the wire. The ``TypedDict`` classes below
document their shapes for readers and editors; no runtime coercion happens, so
a payload the server adds to stays readable rather than being dropped by a
stricter parser.

``TypedDict`` with ``total=False`` is used for shapes whose fields are optional
in the protocol. Required fields are the ones a reply always carries; they are
noted per class.
"""

from __future__ import annotations

from typing import Any, Literal, TypeAlias, TypedDict

API_VERSION_MAJOR = 1
API_VERSION_MINOR = 35

A2UI_VERSION_V1_0 = "1.0"
A2UI_VERSION_V0_9 = "v0.9"
A2UI_BASIC_CATALOG_V1_0 = "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json"
A2UI_MIME_TYPE = "application/a2ui+json"
A2UI_URI_SCHEME = "a2ui"


class A2uiSessionCapabilities(TypedDict):
    """A2UI v1.0 renderer capabilities advertised for a connection or session."""

    version: str
    supported_catalog_ids: list[str]
    accepts_inline_catalogs: bool


CAPABILITY_SURFACES: tuple[tuple[str, tuple[str, ...]], ...] = (
    ("durable_runtime_v1", ("get_runtime_state", "apply_control", "get_control_receipt")),
    ("monitor_v1", ()),
    ("snapshot_marker_v1", ("get_snapshot", "snapshot_marker")),
    ("ask_receipts_v1", ("ask_response.answer_id",)),
    (
        "cancellable_work_v1",
        ("cancel_turn", "cancel_tool_call", "cancel_background_terminal", "list_background_work"),
    ),
    ("background_output_v1", ("background_output",)),
    ("live_todo_v1", ("todo_changed",)),
    ("effective_settings_v1", ("get_effective_settings",)),
    ("package_control_v1", ("package_control",)),
    (
        "package_commands_v1",
        ("runtime_command.package_commands", "runtime_command.package_command"),
    ),
    ("session_fork_at_v1", ("fork_session_at",)),
    ("todo_edit_v1", ("set_todo_status",)),
    ("turn_retry_v1", ("send_message.expected_run_id",)),
    ("consult_fork_v1", ("fork_session.consult", "fork_session.boundary")),
    (
        "a2ui_v1",
        (
            "hello.a2ui",
            "create_session.a2ui",
            "attach_session.a2ui",
            "configure_a2ui",
            "a2ui_event",
            "a2ui_envelope",
        ),
    ),
)

"""Additive capabilities this protocol version defines, with the surfaces each
gates. Mirrors ``CAPABILITY_SURFACES`` in ``crates/harness-api/src/lib.rs``.

``monitor_v1`` gates no method on purpose: a monitor starts and stops through the
existing tool path, so the string only tells a client how to read what comes
back. ``structured_compaction_v1`` sets the same precedent.
"""

ADVERTISED_CAPABILITIES: tuple[str, ...] = tuple(capability for capability, _ in CAPABILITY_SURFACES)

EVENT_CAPABILITIES = ("background_output_v1", "live_todo_v1", "a2ui_v1")

RuntimeCommand: TypeAlias = Literal[
    "skills",
    "context",
    "info",
    "memory",
    "swarm",
    "agents",
    "modelpreset",
    "subagent_model",
    "trim",
    "autoreview",
    "autojudge",
    "transport",
    "fast",
    "overnight",
    "productivity",
    "initiatives",
    "refresh_model_list",
    "continue",
    "resume_all",
    "remote",
    "server_reload",
    "review",
    "judge",
    "subagent",
    "auth",
    "logout",
    "plan",
    "observations",
    "goal",
    "advisor",
    "dirs",
    "mcp",
    "package_commands",
    "package_command",
    "resources",
    "irc",
    "language",
    "timezone",
    "subagents",
    "persona",
    "loop",
]

PackageCommandKind: TypeAlias = Literal["template", "executable"]

"""How one package command runs: a Markdown template or a child process."""


class PackageCommandInfo(TypedDict, total=False):
    """One slash command an installed package supplies.

    ``name`` is what a user types after the slash, ``<package id>:<command>``,
    and the entries belong to the package generation the session observes.
    """

    name: str
    package_id: str
    command: str
    kind: PackageCommandKind
    description: str
    argument_hint: str


class PackageCommandList(TypedDict, total=False):
    """The reply to a ``package_commands`` runtime command."""

    # The package catalog generation the entries were read at; 0 for none.
    generation: int
    commands: list[PackageCommandInfo]


class PackageCommandOutcome(TypedDict, total=False):
    """The reply to a ``package_command`` runtime command.

    A template sets ``text``, the user message it expands to; an executable
    command sets ``output`` and the child's ``data`` after the tool policy
    allowed the call.
    """

    name: str
    package_id: str
    command: str
    kind: PackageCommandKind
    text: str
    output: str
    data: Any


class ToolProcessUsage(TypedDict, total=False):
    """One process a tool of the session started, counted with its descendants.

    ``kind`` is ``bash``, ``background``, ``eval``, ``mcp`` or ``monitor``;
    accept others, because a later runtime may count another tool. The shares
    are percentages of the whole machine: every logical processor together,
    and installed memory.
    """

    kind: str
    label: str
    pid: int
    process_count: int
    cpu_percent: float
    memory_bytes: int
    memory_percent: float


class SessionResources(TypedDict, total=False):
    """The reply to a ``resources`` runtime command, highest CPU share first."""

    cpu_count: int
    memory_total_bytes: int
    processes: list[ToolProcessUsage]
    # What the host could not measure: process_table, cpu_count, memory_total.
    unavailable: list[str]


PackageKind: TypeAlias = Literal["extension", "plugin"]


class PackageControlGlobalScope(TypedDict):
    """Package installed in the user's shared catalog."""

    kind: Literal["global"]


class PackageControlProjectScope(TypedDict):
    """Package installed for one canonical project root."""

    kind: Literal["project"]
    root: str


PackageControlScope: TypeAlias = PackageControlGlobalScope | PackageControlProjectScope


class _PackageControlInstallRequired(TypedDict):
    kind: Literal["install"]
    directory: str
    scope: PackageControlScope


class PackageControlInstallOperation(_PackageControlInstallRequired, total=False):
    """Install one package directory into ``scope``."""

    replace: bool


class PackageControlDisableOperation(TypedDict):
    """Disable an installed package without removing its files."""

    kind: Literal["disable"]
    id: str


class PackageControlEnableOperation(TypedDict):
    """Re-enable a disabled package."""

    kind: Literal["enable"]
    id: str


class PackageControlRemoveOperation(TypedDict):
    """Remove an installed package while reserving its id tombstone."""

    kind: Literal["remove"]
    id: str


class PackageControlSyncInboxOperation(TypedDict):
    """Install every complete directory under ``inbox/``."""

    kind: Literal["sync_inbox"]


class PackageControlStatusOperation(TypedDict):
    """Read the published catalog without changing it."""

    kind: Literal["status"]


PackageControlOperation: TypeAlias = (
    PackageControlInstallOperation
    | PackageControlDisableOperation
    | PackageControlEnableOperation
    | PackageControlRemoveOperation
    | PackageControlSyncInboxOperation
    | PackageControlStatusOperation
)


class PackageControlRequest(TypedDict):
    """One catalog request, identified by a caller-chosen operation id."""

    operation_id: str
    operation: PackageControlOperation


PackageControlState: TypeAlias = Literal["installed", "disabled", "revoked"]


class PackageSummary(TypedDict):
    """One catalog record as a management client sees it."""

    kind: PackageKind
    id: str
    version: str
    name: str
    scope: PackageControlScope
    state: PackageControlState
    generation: int


class PackageInboxSkip(TypedDict):
    """One inbox entry a pass left in place, with the reason."""

    name: str
    reason: str


class _PackageControlReceiptRequired(TypedDict):
    operation_id: str
    generation: int
    catalog: list[PackageSummary]


class PackageControlReceipt(_PackageControlReceiptRequired, total=False):
    """The authoritative answer to one ``package_control`` request.

    ``operation_id``, ``generation``, and ``catalog`` are always present.
    """

    replayed: bool
    changed: list[str]
    skipped: list[PackageInboxSkip]


PermissionDecision: TypeAlias = Literal["allow", "allow_always", "deny"]


class AskOption(TypedDict, total=False):
    """One selectable option in an ``ask_requested`` question."""

    label: str
    description: str


class AskQuestion(TypedDict, total=False):
    """One question the ``ask`` tool wants a person to settle."""

    # Stable id the answer echoes; derived from the position when absent.
    id: str
    question: str
    header: str
    options: list[AskOption]
    # Index into ``options`` the model recommends.
    recommended: int
    multi: bool


class AskSelection(TypedDict):
    """One question's chosen option labels, as sent in ``ask_response``."""

    question_id: str
    selected: list[str]


ErrorCode: TypeAlias = Literal[
    "unsupported_version",
    "unknown_request",
    "unknown_session",
    "invalid_request",
    "internal",
    "unsupported",
]


class SessionEditStats(TypedDict):
    """Cumulative built-in file-tool changes, not net worktree diff."""

    added: int
    removed: int
    approximate: bool


class SessionInfo(TypedDict, total=False):
    session_id: str
    status: str
    edit_stats: SessionEditStats
    # The stored session has a parent, including tasks and forks.
    has_parent: bool
    # Swarm owner, never the transcript's ordinary fork parent.
    parent_session_id: str
    # Stable task/role label, separate from the canonical display title.
    agent_label: str
    # Last persisted swarm lifecycle status, not connection status.
    swarm_status: str
    working_dir: str
    title: str
    # Whether a user client is attached. Omitted by older servers, meaning false.
    user_connected: bool
    # Approximate size of the stored transcript, in bytes.
    transcript_bytes: int
    # Whether the user pinned/saved this session. Omitted when false.
    saved: bool
    # Optional label given alongside the save, shown and searched by pickers.
    save_label: str
    # Persisted transcript update time, the newest-first ordering key.
    updated_at_ms: int
    # Most recent active-process timestamp, when the daemon has one.
    last_active_at_ms: int
    archived: bool
    archived_at_ms: int


class ModelUsage(TypedDict, total=False):
    """Tracked turns with a persisted response, separate from historical picker selections."""

    count: int
    last_used_unix_secs: int | None
    tracking_started_unix_secs: int | None
    selection_count: int
    last_selected_unix_secs: int | None


def compare_model_usage(a: ModelUsage | None, b: ModelUsage | None) -> int:
    """Best-first usage ordering.

    Apply search relevance first and stable identity last.
    """
    if not a or not b:
        return -1 if a else (1 if b else 0)

    def _or(value: int | None, fallback: int) -> int:
        return fallback if value is None else value

    return (
        (b.get("count", 0) - a.get("count", 0))
        or (_or(b.get("last_used_unix_secs"), -1) - _or(a.get("last_used_unix_secs"), -1))
        or (b.get("selection_count", 0) - a.get("selection_count", 0))
        or (_or(b.get("last_selected_unix_secs"), -1) - _or(a.get("last_selected_unix_secs"), -1))
    )


class ModelRouteInfo(TypedDict, total=False):
    model: str
    provider: str
    api_method: str
    available: bool
    detail: str
    usage: ModelUsage


class TextMatch(TypedDict):
    path: str
    line: int
    column: int
    preview: str


class TodoSnapshot(TypedDict, total=False):
    """A session's persisted todo state, as read by the follow-up policy."""

    todos: list[dict[str, Any]]
    plan: dict[str, Any]
    goals: list[dict[str, Any]]
    gate_observations: list[dict[str, Any]]
    long_session_review_due: bool


class TodoEffects(TypedDict, total=False):
    """Persistent effects of a follow-up decision."""

    clear_gate_observations: bool
    mark_long_session_review_delivered: bool


TodoEditRefusal: TypeAlias = Literal["stale_revision", "unknown_item", "invalid_status", "invalid_blocker"]
"""Why a revision-checked todo status edit was refused. The reply still carries
the current list and revision, so the client refreshes from it."""


class ResponseStats(TypedDict, total=False):
    """Durable raw provider counts summed over all assistant rounds in one user turn."""

    duration_secs: float
    input_tokens: int
    output_tokens: int
    cache_read_tokens: int
    cache_creation_tokens: int


class SessionSearchHit(TypedDict, total=False):
    """One transcript hit from ``search_sessions``."""

    session_id: str
    title: str
    # "user", "assistant", or "metadata" for a title/session-level hit.
    role: str
    preview: str
    at: str


ArtifactKind: TypeAlias = Literal["html", "image"]


class ArtifactEntry(TypedDict):
    """One entry from ``list_artifacts``. Metadata only; ``read_file`` serves the bytes."""

    path: str
    kind: ArtifactKind
    bytes: int
    mtime_ms: int


class HistoryMessage(TypedDict, total=False):
    # Only on the final assistant row. Preview/old-server history may omit it.
    response_stats: ResponseStats
    role: str
    content: str
    # Visible answer of an assistant row that also carries a reasoning trace.
    # ``content`` keeps its historical value (every typed block joined);
    # ``answer`` joins only ``text`` blocks and is absent on other rows.
    answer: str
    # The session's stored id for the message this row shows, when the client
    # asked for stored message ids and the daemon rendered the row from one.
    # Absent on rows from a daemon that reports none, and on synthetic rows.
    message_id: str
    # On a ``tool`` row: the stored call it shows. ``content`` keeps the result.
    tool: HistoryToolCall


class HistoryToolCall(TypedDict, total=False):
    call_id: str
    name: str
    # The call's arguments, as the JSON text the model sent.
    input: str
    # Present and true only when the stored result was an error.
    is_error: bool


class UsageSession(TypedDict, total=False):
    """Durable token usage for one session. A metric no request recorded is ``None``."""

    session_id: str
    model: str
    input: int | None
    output: int | None
    cache_read_input: int | None
    cache_creation_input: int | None
    requests: int


class UsageTotals(TypedDict, total=False):
    """Sums across every session in a usage report."""

    input: int | None
    output: int | None
    cache_read_input: int | None
    cache_creation_input: int | None
    requests: int
    sessions: int


class UsageModel(TypedDict, total=False):
    """Usage attributed to one model; ``model`` is ``unknown`` when metadata named none."""

    model: str
    input: int | None
    output: int | None
    cache_read_input: int | None
    cache_creation_input: int | None
    requests: int
    sessions: int


class UsageLimitInfo(TypedDict, total=False):
    """One subscription limit the daemon published for the account."""

    name: str
    used: float | None
    limit: float | None
    unit: str
    resets_at: str | None


class UsageReport(TypedDict, total=False):
    """Reply to ``usage_report``: durable per-request totals, per-model
    aggregates, the active context window, and any published subscription limits.

    ``sessions``, ``totals``, ``models``, ``pricing`` and ``estimated_cost`` are
    always present. A metric no request recorded is ``None``, never zero.
    ``pricing`` is always ``"unknown"`` and ``estimated_cost`` always ``None``:
    this harness carries no price table.
    """

    # Present when the request named one session; absent for the whole account.
    session_id: str
    # One row per session in scope, ordered by session id.
    sessions: list[UsageSession]
    # Sums across ``sessions``. A metric no session recorded stays absent.
    totals: UsageTotals
    # Per-model aggregates, ordered by model id.
    models: list[UsageModel]
    # Context window of the active route, when the daemon knows it.
    context_window: int
    # Subscription limits the daemon published; empty when it reports none.
    limits: list[UsageLimitInfo]
    pricing: str
    estimated_cost: float | None


class RenderedImageSource(TypedDict, total=False):
    kind: str
    tool_name: str
    role: str


class RenderedImageAnchor(TypedDict, total=False):
    kind: str
    id: str
    ordinal: int


class RenderedImage(TypedDict, total=False):
    media_type: str
    data: str
    label: str
    source: RenderedImageSource
    anchor: RenderedImageAnchor
    # Insert before this History.messages index (including hidden rows). Length means append.
    history_message_index: int


#: Base64 image attachment: ``(media_type, base64_data)``.
ImageAttachment: TypeAlias = tuple[str, str]


class MessageModes(TypedDict):
    """How the daemon delivers messages that arrive while it is busy."""

    follow_up_mode: str
    steering_mode: str
    interrupt_mode: str


SettingSource: TypeAlias = Literal["default", "cli", "file", "env"]


class EffectiveSetting(TypedDict, total=False):
    """One daemon value a settings screen may display.

    ``key``, ``label``, ``value`` and ``source`` are always present; ``origin``
    names the flag, variable or file path behind the source and is absent when
    the shipped default supplied the value.
    """

    key: str
    label: str
    value: str
    source: SettingSource
    origin: str


class SessionToolDefinition(TypedDict):
    """A tool definition exposed to the model."""

    name: str
    description: str
    parameters: dict[str, Any]


class ToolConfiguration(TypedDict, total=False):
    """Wire-level session tool policy. Callback functions never cross the wire."""

    enabled: list[str] | None
    disabled: list[str]
    custom: list[SessionToolDefinition]


#: Version of the replication exchange carried inside protocol v1.
REPLICATION_PROTOCOL_VERSION = 1
#: Maximum inline plus referenced records in one page.
MAX_REPLICATION_PAGE_EVENTS = 256
#: Maximum serialized page envelope, including JSON escaping.
MAX_REPLICATION_WIRE_BYTES = 16 * 1024 * 1024
#: Maximum history messages a page may request.
MAX_HISTORY_PAGE = 200
#: History messages returned when the request omits ``limit``.
DEFAULT_HISTORY_PAGE = 50


class CanonicalEventRecord(TypedDict):
    """One original event record, exactly as stored.

    ``canonical_json`` is opaque UTF-8 canonical event text. Never parse it into a
    number model and re-serialize it: u64 values above 2**53, ``1.0``, and ``-0.0``
    survive only as bytes.
    """

    event_id: str
    # The event's own hash, which excludes its ``content_hash`` field.
    content_hash: str
    # The complete canonical event JSON, including ``content_hash``.
    canonical_json: str


class CanonicalRecordRef(TypedDict):
    """A whole canonical record that did not fit the inline envelope."""

    # Zero-based logical position among all inline and referenced records.
    position: int
    event_id: str
    content_hash: str
    # SHA-256 of the complete canonical record bytes.
    sha256: str
    size: int


class PayloadRef(TypedDict):
    """Reference to an original payload blob stored outside the event log."""

    sha256: str
    size: int
    # Always ``canonical_json`` on this wire.
    encoding: str


class SessionBlobChunk(TypedDict):
    """One contiguous 1 MiB chunk of an original blob."""

    sha256: str
    offset: int
    # RFC 4648 standard base64, with padding.
    data_base64: str
    next_offset: int
    total_size: int
    complete: bool


class SessionHeads(TypedDict, total=False):
    """Reply to ``list_session_heads`` and ``select_session_head``."""

    session_id: str
    heads: list[str]
    # Absent when several heads need an explicit host-local selection.
    selected_head: str


class SessionHistoryPage(TypedDict, total=False):
    """Reply to ``get_history_page``."""

    session_id: str
    # The fixed head this page was computed on.
    head: str
    # Oldest first.
    messages: list[HistoryMessage]
    # Opaque continuation, passed back as ``before_event_id``.
    next_cursor: str


class SessionMarkdown(TypedDict, total=False):
    """Reply to ``export_session_markdown``."""

    session_id: str
    # Full Markdown transcript: secrets redacted, long tool results truncated
    # with a marker.
    markdown: str


class SessionHtml(TypedDict, total=False):
    """Reply to ``export_session_html``."""

    session_id: str
    # Standalone HTML report: every transcript character escaped, the stylesheet
    # inline, and nothing loaded from the network.
    html: str


class SessionEventPage(TypedDict, total=False):
    """Reply to ``export_session_events``."""

    session_id: str
    heads: list[str]
    events: list[CanonicalEventRecord]
    next_cursor: str
    blob_refs: list[PayloadRef]
    record_refs: list[CanonicalRecordRef]


class SessionImportResult(TypedDict, total=False):
    """Reply to ``import_session_events``."""

    session_id: str
    accepted_ids: list[str]
    heads: list[str]
    retry_cursor: str
    conflict_heads: list[str]


class SessionBlobStatus(TypedDict):
    """Reply to ``get_session_blob_status`` and ``import_session_blob``."""

    session_id: str
    sha256: str
    received: int
    total_size: int
    complete: bool


class SessionRecordBlobStatus(TypedDict):
    """Reply to ``get_session_record_blob_status`` and ``import_session_record_blob``."""

    session_id: str
    reference: CanonicalRecordRef
    received: int
    total_size: int
    complete: bool


class RuntimeJournalSummary(TypedDict, total=False):
    """The journal file behind one session's runtime state."""

    # A journal exists on disk; ``False`` with zero counts is not an error.
    exists: bool
    # Restart-scoped generation on disk; 0 before the first row.
    generation: int
    last_seq: int
    bytes: int
    records: int
    # The journal cannot take another row and needs operator attention.
    read_only: bool


class RuntimeRunSummary(TypedDict, total=False):
    run_id: str
    # RFC 3339 UTC.
    started_at: str
    input_id: str


class RuntimeQueueSummary(TypedDict):
    """How much work is queued or in flight. Content is deliberately absent."""

    live_inputs: int
    # Started, or sealed in doubt.
    undetermined_inputs: int
    live_input_bytes: int


class RuntimeReceiptSummary(TypedDict, total=False):
    input_id: str
    # ``committed`` or ``cancelled``.
    phase: str
    seq: int
    run_id: str


class RuntimeMonitorSummary(TypedDict, total=False):
    monitor_id: str
    # Monitor kind, for example ``file`` or ``command``.
    kind: str
    stopped: bool
    # The monitor's own checkpoint summary, never its spec.
    last_summary: str


class RuntimeStopSummary(TypedDict, total=False):
    run_id: str
    # ``completed``, ``user_cancelled``, ``shutdown``, ``provider_error``,
    # ``timeout``, ``loop_guard``, ``limit``, or ``interrupted_unknown``.
    cause: str
    # RFC 3339 UTC.
    at: str


class RuntimeStateSummary(TypedDict, total=False):
    """One session's durable runtime journal, summarised. Never the queued text."""

    journal: RuntimeJournalSummary
    # Runs still open, oldest first.
    runs: list[RuntimeRunSummary]
    queue: RuntimeQueueSummary
    # Terminal input receipts, most recent first.
    receipts: list[RuntimeReceiptSummary]
    monitors: list[RuntimeMonitorSummary]
    # Wakes produced but not yet acknowledged by a delivered input.
    pending_wakes: int
    # Controls recorded but not yet terminal.
    pending_controls: int
    # Why the last turn ended, without reading the transcript.
    last_stop: RuntimeStopSummary


RuntimeControlOutcome: TypeAlias = Literal[
    "applying",
    "terminal",
    "replay",
    "conflict",
    "unknown",
    "indeterminate",
]


class RuntimeControlReceipt(TypedDict, total=False):
    """What is known about one control operation."""

    operation_id: str
    action: str
    outcome: RuntimeControlOutcome
    # The action's own result once terminal. Never command output.
    result: Any
    # Ready-to-display one-line status.
    message: str


class ApprovalAckReceipt(TypedDict):
    """The approval id the daemon confirmed as acked."""

    request_id: str


class FailoverAckReceipt(TypedDict):
    """The failover announcement the daemon confirmed as acked.

    ``from_`` mirrors the ``ack_failover`` argument name; on the wire the same
    value travels as ``from``.
    """

    chain_id: str
    from_: str
    to: str
    attempt: int


class SnapshotMarkerInfo(TypedDict):
    """The boundary a snapshot was taken at."""

    # Restart-scoped; a restart changes it.
    generation: str
    seq: int
    # The id the paired ``snapshot`` reply carries.
    marker_id: str


class SessionSnapshot(TypedDict, total=False):
    """One consistent view of runtime state plus a bounded history tail."""

    generation: str
    seq: int
    marker_id: str
    state: RuntimeStateSummary
    # Oldest first, like ``history``.
    messages: list[HistoryMessage]
    next_history_cursor: str
    # The tail or byte budget cut the history short.
    truncated: bool


class StoreErrorDetail(TypedDict, total=False):
    """Finer cause on an error frame. Old servers omit it; old clients ignore it."""

    store_code: str
    retryable: bool
    accepted_ids: list[str]
    retry_cursor: str
    conflict_heads: list[str]


TurnStopReason: TypeAlias = Literal[
    "interrupted",
    "failure",
    "crash",
    "provider_guardrail",
    "limit_reached",
    "unknown",
]
"""Natural completion has no stop reason. Transport loss is not proof of a crash."""


ToolVerdict: TypeAlias = Literal[
    "ok",
    "partial",
    "truncated",
    "withheld",
    "rejected",
    "failed",
    "interrupted",
]
"""How a tool call ended, as the daemon judged it. A newer daemon may send a name outside this list."""


#: Request payloads. Each ``req`` discriminator's shape is documented by the
#: matching ``HoronAgentClient`` method, which builds it field for field.
ApiRequest: TypeAlias = dict[str, Any]
#: Event payloads, known or not. Narrow on ``ev`` before reading fields.
ApiEvent: TypeAlias = dict[str, Any]
#: Any frame off the wire, known or not. Narrow with :func:`is_known_event`.
AnyApiEvent: TypeAlias = dict[str, Any]
#: An event kind this SDK does not know about, kept for forward compatibility.
UnknownApiEvent: TypeAlias = dict[str, Any]
ApiEventKind: TypeAlias = str
ClientFrame: TypeAlias = dict[str, Any]
ServerFrame: TypeAlias = dict[str, Any]


#: Every event tag the SDK knows about, for drift checks and routing.
KNOWN_EVENT_KINDS: tuple[str, ...] = (
    "runtime_command_result",
    "package_control",
    "hello_ok",
    "ok",
    "error",
    "sessions",
    "attached",
    "session_forked",
    "history",
    "side_pane_images",
    "pong",
    "text_delta",
    "text_done",
    "text_replace",
    "reasoning_delta",
    "reasoning_done",
    "tool_start",
    "tools",
    "message_modes",
    "effective_settings",
    "tool_call",
    "tool_input_delta",
    "tool_exec",
    "tool_done",
    "tool_args_repaired",
    "degradation_receipts",
    "token_usage",
    "kv_cache_miss",
    "turn_done",
    "soft_interrupt_injected",
    "peer_user_message",
    "soft_interrupts_cancelled",
    "background_tool_result",
    "turn_stopped",
    "wake_requested",
    "background_progress",
    "message_accepted",
    "permission_request",
    "approval_pending",
    "approval_resolved",
    "failover_switched",
    "run_needs_human_resume",
    "approval_ack",
    "failover_ack",
    "ask_requested",
    "session_status",
    "session_recovery",
    "connection_phase",
    "model_info",
    "models",
    "runtime_info",
    "credential_updated",
    "file_content",
    "files",
    "text_matches",
    "file_status",
    "todo_state",
    "todo_edit_result",
    "background_output",
    "todo_changed",
    "session_search_results",
    "artifacts",
    "usage_report",
    "compacted",
    "session_renamed",
    "session_heads",
    "session_history_page",
    "session_markdown",
    "session_html",
    "session_event_page",
    "session_import_result",
    "session_blob_chunk",
    "session_blob_status",
    "session_record_blob_status",
    "runtime_state",
    "control_receipt",
    "snapshot_marker",
    "snapshot",
    "cancel_turn_result",
    "tool_call_cancel_result",
    "background_work_list",
    "a2ui_envelope",
)

#: Every request tag the SDK can send.
KNOWN_REQUEST_KINDS: tuple[str, ...] = (
    "runtime_command",
    "hello",
    "list_sessions",
    "archive_session",
    "restore_session",
    "delete_session",
    "set_retention_policy",
    "create_session",
    "attach_session",
    "fork_session",
    "fork_session_at",
    "transfer_session",
    "detach_session",
    "configure_tools",
    "list_tools",
    "get_message_modes",
    "get_effective_settings",
    "tool_result",
    "send_message",
    "cancel",
    "soft_interrupt",
    "get_history",
    "peek_session",
    "clear",
    "rewind",
    "permission_response",
    "approval_ack",
    "ask_response",
    "failover_ack",
    "list_models",
    "get_runtime_info",
    "usage_report",
    "set_api_key",
    "clear_api_key",
    "notify_auth_changed",
    "invalidate_usage",
    "read_file",
    "find_files",
    "search_text",
    "file_status",
    "search_sessions",
    "list_artifacts",
    "get_todo_state",
    "ack_todo_follow_up",
    "set_todo_status",
    "set_model",
    "set_reasoning_effort",
    "compact",
    "rename_session",
    "set_initial_title",
    "set_session_saved",
    "rewind_undo",
    "cancel_soft_interrupts",
    "background_tool",
    "list_session_heads",
    "select_session_head",
    "get_history_page",
    "export_session_events",
    "import_session_events",
    "export_session_blob",
    "import_session_blob",
    "get_session_blob_status",
    "export_session_record_blob",
    "import_session_record_blob",
    "export_session_markdown",
    "export_session_html",
    "package_control",
    "get_session_record_blob_status",
    "get_runtime_state",
    "apply_control",
    "get_control_receipt",
    "get_snapshot",
    "cancel_turn",
    "cancel_tool_call",
    "cancel_background_terminal",
    "list_background_work",
    "ping",
    "configure_a2ui",
    "a2ui_event",
)


def is_known_event(frame: AnyApiEvent) -> bool:
    """Whether this SDK knows the event tag ``frame["ev"]``."""
    return frame.get("ev") in KNOWN_EVENT_KINDS
