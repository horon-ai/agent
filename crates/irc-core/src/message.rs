//! Message types exchanged on the bus.

use futures::future::BoxFuture;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

/// Shared, cheaply cloned session identifier.
pub type AgentId = Arc<str>;

/// Identity of one `send` call, shared by all of its delivery legs.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MessageId(pub u64);

impl fmt::Display for MessageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Sender identity metadata attached to an [`IrcMessage`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SenderMeta {
    pub handle: Option<Arc<str>>,
    pub workspace: Option<Arc<str>>,
}

/// One delivered message, with the per-leg ordering sequence.
#[derive(Clone, Debug)]
pub struct IrcMessage {
    pub id: MessageId,
    pub seq: u64,
    pub from: AgentId,
    pub to: AgentId,
    pub from_handle: Option<Arc<str>>,
    pub from_workspace: Option<Arc<str>>,
    pub body: Arc<str>,
    pub ts_ms: u64,
    pub reply_to: Option<MessageId>,
    pub broadcast: bool,
    pub progress: bool,
    pub wake_relay: bool,
    pub external: bool,
    pub hop: u32,
}

/// A caller's request to send one message.
#[derive(Clone, Debug)]
pub struct SendRequest {
    pub from: AgentId,
    pub to: String,
    pub body: String,
    pub reply_to: Option<MessageId>,
    pub progress: bool,
    pub wake_relay: bool,
    pub nonce: Option<String>,
    pub hop: u32,
}

/// How a single leg of a send reached its target.
pub enum DeliverResult {
    Injected,
    Woken,
    Unavailable(String),
    Errored(String),
}

/// A receipt's outcome after mapping [`DeliverResult`] onto success or failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Injected,
    Woken,
    Failed(String),
}

/// Per-target outcome of one send leg.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub to: AgentId,
    pub outcome: Outcome,
}

/// Result of a `send` call: one message id and one receipt per target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendReport {
    pub message_id: MessageId,
    pub receipts: Vec<Receipt>,
}

impl SendReport {
    /// Number of legs that were not failures.
    pub fn delivered(&self) -> usize {
        self.receipts
            .iter()
            .filter(|receipt| !matches!(receipt.outcome, Outcome::Failed(_)))
            .count()
    }
}

/// A resolved messaging peer.
#[derive(Clone, Debug)]
pub struct Endpoint {
    pub id: AgentId,
    pub handle: Option<Arc<str>>,
    pub parent: Option<AgentId>,
    pub status: Arc<str>,
    pub workspace: Option<Arc<str>>,
    pub external: bool,
}

/// External daemon session visible in the peer roster.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalPeerInfo {
    pub session_id: AgentId,
    pub handle: Option<Arc<str>>,
    pub workspace: Option<Arc<str>>,
    pub status: Arc<str>,
    pub allowed: bool,
}

/// Why an external cross-session IRC delivery was denied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IrcAuthorizeError {
    Denied(String),
    ConsentRequired(String),
    ConsentTimedOut(String),
    HostingBlocked(String),
    WakeBudgetExceeded { limit: usize, window_secs: u64 },
}

impl fmt::Display for IrcAuthorizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Denied(reason) => write!(f, "external IRC denied: {reason}"),
            Self::ConsentRequired(reason) => write!(f, "external IRC consent required: {reason}"),
            Self::ConsentTimedOut(reason) => write!(f, "external IRC consent timed out: {reason}"),
            Self::HostingBlocked(reason) => write!(f, "external IRC blocked by hosting policy: {reason}"),
            Self::WakeBudgetExceeded { limit, window_secs } => write!(
                f,
                "external IRC wake budget reached ({limit} wakes per {window_secs}s); user input resets it"
            ),
        }
    }
}

impl std::error::Error for IrcAuthorizeError {}

/// Address resolution, visibility, and external-session authorization.
pub trait Directory: Send + Sync {
    fn resolve<'a>(&'a self, sender: &'a str, target: &'a str) -> BoxFuture<'a, Result<Endpoint, String>>;
    fn broadcast_targets<'a>(&'a self, sender: &'a str) -> BoxFuture<'a, Result<Vec<Endpoint>, String>>;
    fn roster<'a>(&'a self, sender: &'a str) -> BoxFuture<'a, Vec<Endpoint>>;

    /// Authorize an external send (`target.external == true`). Internal sends
    /// (`!target.external`) bypass this call completely on the hot path.
    fn authorize<'a>(
        &'a self,
        _sender: &'a str,
        _target: &'a Endpoint,
        _body_preview: &'a str,
    ) -> BoxFuture<'a, Result<(), IrcAuthorizeError>> {
        Box::pin(async { Ok(()) })
    }

    /// Synchronous metadata lookup for `sender` (handle and workspace).
    fn sender_meta(&self, _sender: &str) -> SenderMeta {
        SenderMeta::default()
    }

    /// Live child sessions owned by `sender` (across both `subagents` and `swarm` modes).
    fn active_children<'a>(&'a self, _sender: &'a str) -> BoxFuture<'a, Vec<AgentId>> {
        Box::pin(async { Vec::new() })
    }

    /// Peers that can initiate a conversation before the caller has sent anything.
    /// Direct replies to outstanding sends are tracked separately by the bus.
    fn wait_targets<'a>(&'a self, sender: &'a str) -> BoxFuture<'a, Vec<AgentId>> {
        self.active_children(sender)
    }

    /// External sessions currently hosted in the same daemon outside `sender`'s own tree.
    fn external_roster<'a>(&'a self, _sender: &'a str) -> BoxFuture<'a, Vec<ExternalPeerInfo>> {
        Box::pin(async { Vec::new() })
    }
}

/// Side-effecting hand-off into a live session.
pub trait Deliver: Send + Sync {
    fn deliver<'a>(
        &'a self,
        target: &'a Endpoint,
        message: &'a IrcMessage,
        from_parent: bool,
    ) -> BoxFuture<'a, DeliverResult>;
    fn has_pending_input<'a>(&'a self, agent: &'a str) -> BoxFuture<'a, bool>;
    fn can_respond<'a>(&'a self, agent: &'a str) -> BoxFuture<'a, bool>;
}

/// Bus limits taken from configuration.
#[derive(Clone, Debug)]
pub struct IrcLimits {
    pub mailbox_cap: usize,
    pub max_body_bytes: usize,
    pub wait_max: Duration,
    pub broadcast_concurrency: usize,
    /// Per-pair rate cap within `peer_rate_window`. Zero disables the cap
    /// (used by bare unit and throughput harnesses; runtime config floors it >= 1).
    pub peer_rate_limit: usize,
    pub peer_rate_window: Duration,
    /// Maximum consecutive unattended auto-turn hops. Zero disables the cap
    /// (runtime config floors it >= 1).
    pub max_auto_turns: u32,
}

impl Default for IrcLimits {
    fn default() -> Self {
        Self {
            mailbox_cap: 100,
            max_body_bytes: 65536,
            wait_max: Duration::from_secs(300),
            broadcast_concurrency: 16,
            peer_rate_limit: 0,
            peer_rate_window: Duration::from_secs(60),
            max_auto_turns: 0,
        }
    }
}

/// Which messages a [`crate::IrcBus::wait`] consumes.
pub struct WaitFilter {
    pub from: Option<AgentId>,
    pub direct_only: bool,
}

impl WaitFilter {
    pub(crate) fn accepts(&self, message: &IrcMessage) -> bool {
        if let Some(from) = self.from.as_ref()
            && message.from != *from
        {
            return false;
        }
        !self.direct_only || (!message.broadcast && !message.progress)
    }
}

/// Why a wait returned.
pub enum WaitOutcome {
    Message(IrcMessage),
    Timeout,
    NothingToWaitFor,
    Unanswerable(Vec<AgentId>),
    PendingInput,
    Cancelled,
}

/// A direct send with no reply yet.
pub struct Unanswered {
    pub to: AgentId,
    pub seq: u64,
    pub promised: bool,
}

/// A rejected send.
#[derive(Debug, PartialEq, Eq)]
pub enum IrcError {
    EmptyBody,
    BodyTooLarge { bytes: usize, max: usize },
    SelfSend,
    ProgressBroadcast,
    Directory(String),
    Unauthorized { to: String, reason: String },
    RateLimited { to: String, limit: usize, window_secs: u64 },
    LoopLimitReached { to: String, hop: u32, max_hops: u32 },
}

impl fmt::Display for IrcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyBody => write!(f, "message body is empty"),
            Self::BodyTooLarge { bytes, max } => {
                write!(f, "message body is {bytes} bytes, over the {max} byte limit")
            }
            Self::SelfSend => write!(f, "cannot send a message to yourself"),
            Self::ProgressBroadcast => write!(f, "progress messages cannot be broadcast"),
            Self::Directory(reason) => write!(f, "{reason}"),
            Self::Unauthorized { to, reason } => write!(f, "cannot message \"{to}\": {reason}"),
            Self::RateLimited { to, limit, window_secs } => write!(
                f,
                "rate limit reached for \"{to}\" ({limit} messages per {window_secs}s)"
            ),
            Self::LoopLimitReached { to, hop, max_hops } => write!(
                f,
                "auto-turn loop limit reached sending to \"{to}\" (hop {hop} exceeds max {max_hops}); user input resets the counter"
            ),
        }
    }
}

impl std::error::Error for IrcError {}

/// Bus counters.
#[derive(Clone, Copy, Debug, Default)]
pub struct IrcStats {
    pub sent: u64,
    pub body_allocations: u64,
    pub mailbox_high_water: u64,
    pub mailbox_dropped: u64,
    pub waiters_live: u64,
    pub broadcast_inflight_high_water: u64,
    pub deduplicated: u64,
    pub rate_limited: u64,
    pub loop_blocked: u64,
}
