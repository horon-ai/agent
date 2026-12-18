use horon_agent_plan::PlanItem;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
use std::path::PathBuf;

mod effort;
pub use effort::clamp_spawn_effort;

pub const MAX_SWARM_COMPLETION_REPORT_CHARS: usize = 4000;
pub const SWARM_COMPLETION_REPORT_MARKER: &str = "SWARM COMPLETION REPORT REQUIRED";

/// Message/report bodies longer than this get a derived preview when the sender
/// omits `tldr`, so receiving UIs can still collapse them with an expand control.
pub const SWARM_TLDR_REQUIRED_OVER_CHARS: usize = 240;

/// Recommended upper bound for a sender-provided `tldr`, not a hard limit.
/// Models should keep collapsed summaries short, but length must not block delivery.
pub const MAX_SWARM_TLDR_CHARS: usize = 200;

/// Validate a sender-provided `tldr` against the message body it summarizes.
///
/// Returns the normalized (trimmed, whitespace-collapsed) tldr when present,
/// `Ok(None)` when the body is short enough to not need one, and a derived
/// preview when a long body is missing a tldr. Missing or overlong summaries
/// must never block delivery. The result signature is retained for compatibility.
pub fn validate_swarm_tldr(tldr: Option<&str>, body: &str, _context: &str) -> Result<Option<String>, String> {
    let normalized = tldr
        .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|t| !t.is_empty());

    if normalized.is_some() {
        return Ok(normalized);
    }

    let body_chars = body.chars().count();
    if body_chars > SWARM_TLDR_REQUIRED_OVER_CHARS {
        let preview = truncate_detail(body, MAX_SWARM_TLDR_CHARS);
        return Ok((!preview.is_empty()).then_some(preview));
    }

    Ok(None)
}

/// Absolute maximum number of live members in a single swarm. Servers also apply
/// the lower configurable live-worker RAM budget before reaching this hard stop.
pub const MAX_SWARM_MEMBERS: usize = 1000;

/// Upper bound for a member's derived task label, sized for one-line UI chips.
pub const MAX_SWARM_TASK_LABEL_CHARS: usize = 48;

/// Derive a short, stable task label from a spawn prompt or task assignment.
///
/// Takes the first non-empty line, strips common markdown/list prefixes,
/// collapses whitespace, and truncates on a char boundary with an ellipsis.
/// Returns `None` when the text has no usable content.
pub fn derive_swarm_task_label(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let line = line
        .trim_start_matches(['#', '-', '*', '>', ' '])
        .trim_end_matches(':')
        .trim();
    let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    if collapsed.chars().count() <= MAX_SWARM_TASK_LABEL_CHARS {
        return Some(collapsed);
    }
    let truncated: String = collapsed
        .chars()
        .take(MAX_SWARM_TASK_LABEL_CHARS.saturating_sub(1))
        .collect();
    Some(format!("{}…", truncated.trim_end()))
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SwarmRole {
    Agent,
    Coordinator,
    Other(String),
}

impl SwarmRole {
    pub fn as_str(&self) -> Cow<'_, str> {
        match self {
            Self::Agent => Cow::Borrowed("agent"),
            Self::Coordinator => Cow::Borrowed("coordinator"),
            Self::Other(value) => Cow::Borrowed(value.as_str()),
        }
    }
}

impl From<String> for SwarmRole {
    fn from(value: String) -> Self {
        match value.as_str() {
            "agent" => Self::Agent,
            "coordinator" => Self::Coordinator,
            _ => Self::Other(value),
        }
    }
}

impl Serialize for SwarmRole {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str().as_ref())
    }
}

impl<'de> Deserialize<'de> for SwarmRole {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(Self::from(String::deserialize(deserializer)?))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SwarmLifecycleStatus {
    Spawned,
    Ready,
    Running,
    RunningStale,
    Completed,
    Done,
    Failed,
    Stopped,
    Crashed,
    Queued,
    Blocked,
    Pending,
    Todo,
    Other(String),
}

impl SwarmLifecycleStatus {
    pub fn as_str(&self) -> Cow<'_, str> {
        match self {
            Self::Spawned => Cow::Borrowed("spawned"),
            Self::Ready => Cow::Borrowed("ready"),
            Self::Running => Cow::Borrowed("running"),
            Self::RunningStale => Cow::Borrowed("running_stale"),
            Self::Completed => Cow::Borrowed("completed"),
            Self::Done => Cow::Borrowed("done"),
            Self::Failed => Cow::Borrowed("failed"),
            Self::Stopped => Cow::Borrowed("stopped"),
            Self::Crashed => Cow::Borrowed("crashed"),
            Self::Queued => Cow::Borrowed("queued"),
            Self::Blocked => Cow::Borrowed("blocked"),
            Self::Pending => Cow::Borrowed("pending"),
            Self::Todo => Cow::Borrowed("todo"),
            Self::Other(value) => Cow::Borrowed(value.as_str()),
        }
    }
}

impl From<String> for SwarmLifecycleStatus {
    fn from(value: String) -> Self {
        match value.as_str() {
            "spawned" => Self::Spawned,
            "ready" => Self::Ready,
            "running" => Self::Running,
            "running_stale" => Self::RunningStale,
            "completed" => Self::Completed,
            "done" => Self::Done,
            "failed" => Self::Failed,
            "stopped" => Self::Stopped,
            "crashed" => Self::Crashed,
            "queued" => Self::Queued,
            "blocked" => Self::Blocked,
            "pending" => Self::Pending,
            "todo" => Self::Todo,
            _ => Self::Other(value),
        }
    }
}

impl Serialize for SwarmLifecycleStatus {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str().as_ref())
    }
}

impl<'de> Deserialize<'de> for SwarmLifecycleStatus {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(Self::from(String::deserialize(deserializer)?))
    }
}

/// Durable, persistable portion of a swarm member.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SwarmMemberRecord {
    pub session_id: String,
    pub working_dir: Option<PathBuf>,
    pub swarm_id: Option<String>,
    pub swarm_enabled: bool,
    pub status: SwarmLifecycleStatus,
    pub detail: Option<String>,
    /// Stable label of the task/role this member was spawned or assigned for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_label: Option<String>,
    pub friendly_name: Option<String>,
    pub report_back_to_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_completion_report: Option<String>,
    pub role: SwarmRole,
    pub is_headless: bool,
}

pub fn append_swarm_completion_report_instructions(message: &str) -> String {
    if message.contains(SWARM_COMPLETION_REPORT_MARKER) {
        return message.to_string();
    }

    let mut out = message.trim_end().to_string();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str("<system-reminder>\n");
    out.push_str(SWARM_COMPLETION_REPORT_MARKER);
    out.push_str(
        "\nBefore finishing, call the swarm tool with action=\"report\" to submit your completion report. \
Include a concise message, validation/tests performed, and blockers or follow-ups. \
After the report tool succeeds, also write a brief final assistant response. \
Do not finish with only tool output, a lifecycle status change, or no final response. \
Do not send a separate DM for the final report unless you need interactive coordination before finishing.\n",
    );
    out.push_str("</system-reminder>");
    out
}

/// Idempotency marker for [`append_deep_node_instructions`].
pub const SWARM_DEEP_NODE_MARKER: &str = "DEEP TASK GRAPH NODE";

/// Append the deep-mode execution contract to a task-graph node assignment.
///
/// Deep mode's comprehensiveness is structural: it only materializes when every
/// worker knows it can decompose its node into parallel children and must close
/// its node with a typed artifact. A freshly spawned worker has none of that
/// context (the seeding session's `swarm-deep` directive is not inherited), so
/// without this the budget goes unused: workers grind through nodes serially
/// and auto-complete without artifacts, silently downgrading deep mode to
/// light. This directive travels with the assignment itself, so it reaches
/// every worker at any spawn depth. Idempotent via [`SWARM_DEEP_NODE_MARKER`].
pub fn append_deep_node_instructions(message: &str, node_id: &str) -> String {
    if message.contains(SWARM_DEEP_NODE_MARKER) {
        return message.to_string();
    }

    let explicitly_non_expandable = message.to_ascii_lowercase().contains("do not expand this node");

    let mut out = message.trim_end().to_string();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str("<system-reminder>\n");
    out.push_str(SWARM_DEEP_NODE_MARKER);
    if explicitly_non_expandable {
        out.push_str(&format!(
            "\nYou are executing node '{node_id}' of a deep task graph. The planner explicitly marked this node as bounded and non-expandable. Do NOT call expand_node, even if the node contains multiple concerns. Execute the assigned scope atomically, then call the swarm tool with action=\"complete_node\", node_id=\"{node_id}\", and a typed artifact containing findings, evidence (file:line refs), validation, open_questions, a REQUIRED confidence (low, medium, or high), and an honest what_i_did_not_check list. A turn that ends without complete_node gets re-queued and may fail.\n"
        ));
        out.push_str("</system-reminder>");
        return out;
    }
    out.push_str(&format!(
        "\nYou are executing node '{node_id}' of a deep task graph with a configurable parallel agent \
budget (32 live workers by default, with a hard maximum of {MAX_SWARM_MEMBERS}; use available \
parallelism deliberately, but do not spawn redundant agents). \
Choose one of exactly two finishes for this node:\n\
1. Decompose for parallelism: if this node contains more than one independently checkable \
concern, do NOT work through it serially. Call the swarm tool with action=\"expand_node\", \
node_id=\"{node_id}\", and MANY independent children (add depends_on edges only for real data \
dependencies, so the ready set stays wide). Then finish your turn; the children fan out to \
parallel agents and you will be re-woken to synthesize their results.\n\
2. Execute atomically: do the work, then call the swarm tool with action=\"complete_node\", \
node_id=\"{node_id}\", and a typed artifact: findings, evidence (file:line refs), validation, \
open_questions, a REQUIRED confidence (low, medium, or high; report low honestly, it routes \
follow-up work to shore up your scope instead of counting against you), and an honest \
what_i_did_not_check (the critique gate turns those into new nodes, so listing them is how \
coverage grows).\n\
These are the ONLY two ways this node can close: a turn that ends without expand_node or \
complete_node gets the node re-queued to a fresh agent, and a repeat fails it.\n"
    ));
    out.push_str("</system-reminder>");
    out
}

/// Append the deep-mode gate contract to a critique/verify gate assignment.
///
/// Gates are the adversarial half of deep mode: they exist to spend budget on
/// gaps. A gate that just rubber-stamps its parent wastes the swarm's capacity,
/// so the directive names the two legal finishes (`inject_gap` with new nodes,
/// or `complete_node` when genuinely clean) and reminds the gate to mine the
/// children's `what_i_did_not_check` lists. `audited_ids` is the gate's audit
/// scope: the server rejects a pass whose artifact does not account for each of
/// these ids by name (enumerated accounting is what separates an audit from a
/// rubber stamp), so the directive lists them up front. `low_confidence_siblings`
/// are completed scope nodes whose artifacts self-reported low confidence: the
/// strictest debts, named as priority probe targets. Shares the idempotency
/// marker with [`append_deep_node_instructions`] since a single assignment gets
/// exactly one deep directive.
pub fn append_deep_gate_instructions(
    message: &str,
    gate_id: &str,
    audited_ids: &[String],
    low_confidence_siblings: &[String],
) -> String {
    if message.contains(SWARM_DEEP_NODE_MARKER) {
        return message.to_string();
    }

    let mut out = message.trim_end().to_string();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str("<system-reminder>\n");
    out.push_str(SWARM_DEEP_NODE_MARKER);
    out.push_str(&format!(
        "\nYou are executing critique/verify gate '{gate_id}' of a deep task graph. Your job is \
to find gaps, not to pass work through. Read every audited artifact, especially each \
what_i_did_not_check list, and probe them. Finish in one of exactly two ways:\n\
1. Gaps or failures found: call the swarm tool with action=\"inject_gap\", \
gate_id=\"{gate_id}\", and one new node per gap (they run in parallel and you re-run \
afterwards). The parent cannot close until they drain, so be thorough now. Injecting nodes \
is SUCCESS for a gate, not failure: a growing graph is the system working.\n\
2. Genuinely clean: call the swarm tool with action=\"complete_node\", node_id=\"{gate_id}\", \
and an artifact whose findings account for EVERY node you audited BY ID with what you \
checked and why no gaps remain. The server rejects a pass whose findings/open_questions \
do not name each audited node id.\n"
    ));
    if !audited_ids.is_empty() {
        out.push_str(&format!(
            "AUDIT SCOPE: you are auditing node(s) [{}]. A passing artifact must address each \
of these ids explicitly.\n",
            audited_ids.join(", ")
        ));
    }
    if !low_confidence_siblings.is_empty() {
        out.push_str(&format!(
            "PRIORITY: sibling node(s) [{}] completed with LOW confidence. The server will \
REJECT your pass unless you either inject follow-up nodes that shore up that work, or name \
each of those ids in your artifact findings with why the low confidence is acceptable. \
Injecting follow-ups adds breadth but does not erase the record: when you re-run after they \
drain, your passing artifact must STILL name each low-confidence id (e.g. 'X was shored up \
by Y').\n",
            low_confidence_siblings.join(", ")
        ));
    }
    out.push_str("Do not pass the gate without doing one of these.\n");
    out.push_str("</system-reminder>");
    out
}

pub fn format_structured_completion_report(message: &str, validation: Option<&str>, follow_up: Option<&str>) -> String {
    let mut report = message.trim().to_string();
    if let Some(validation) = validation.map(str::trim).filter(|value| !value.is_empty()) {
        if !report.is_empty() {
            report.push_str("\n\n");
        }
        report.push_str("Validation:\n");
        report.push_str(validation);
    }
    if let Some(follow_up) = follow_up.map(str::trim).filter(|value| !value.is_empty()) {
        if !report.is_empty() {
            report.push_str("\n\n");
        }
        report.push_str("Follow-ups/blockers:\n");
        report.push_str(follow_up);
    }
    report
}

pub fn normalize_completion_report(report: Option<String>) -> Option<String> {
    let report = report?.trim().to_string();
    if report.is_empty() {
        return None;
    }

    let char_count = report.chars().count();
    if char_count <= MAX_SWARM_COMPLETION_REPORT_CHARS {
        return Some(report);
    }

    let suffix = "\n\n[Report truncated by horon-agent before delivery.]";
    let keep_chars = MAX_SWARM_COMPLETION_REPORT_CHARS.saturating_sub(suffix.chars().count());
    let mut truncated: String = report.chars().take(keep_chars).collect();
    truncated.push_str(suffix);
    Some(truncated)
}

fn completion_status_intro(name: &str, status: &str) -> String {
    match status {
        "ready" => format!("Agent {} finished their work and is ready for more.", name),
        "failed" => format!("Agent {} finished with status failed.", name),
        "stopped" => format!("Agent {} stopped.", name),
        "crashed" => format!("Agent {} crashed while working.", name),
        _ => format!("Agent {} completed their work.", name),
    }
}

fn completion_followup(status: &str, has_report: bool) -> &'static str {
    match (status, has_report) {
        ("ready", true) => {
            "Use assign_task to give them more work, stop to remove them, or summary/read_context for full context."
        }
        ("ready", false) => {
            "Use summary/read_context to inspect results, assign_task for more work, or stop to remove them."
        }
        ("failed", true) => "Use summary/read_context for full context, retry with guidance, or stop to remove them.",
        ("failed", false) => {
            "Use summary/read_context to inspect results, assign_task to retry with guidance, or stop to remove them."
        }
        ("stopped", _) => "Use summary/read_context to inspect results or stop to remove them.",
        ("crashed", _) => {
            "Any swarm task assignments they held are requeued automatically where possible. \
             Check plan_status, and spawn a replacement or use retry/assign_task if work remains."
        }
        (_, true) => {
            "Use assign_task to give them new work, stop to remove them, or summary/read_context for full context."
        }
        (_, false) => "Use assign_task to give them new work, or stop to remove them.",
    }
}

pub fn completion_notification_message(name: &str, status: &str, report: Option<&str>) -> String {
    let intro = completion_status_intro(name, status);
    let followup = completion_followup(status, report.is_some());
    match report {
        Some(report) => format!("{intro}\n\nReport:\n{report}\n\n{followup}"),
        None => format!("{intro}\n\nNo final textual report was produced. {followup}"),
    }
}

pub fn truncate_detail(text: &str, max_len: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim();
    let max_len = max_len.max(1);
    if trimmed.chars().count() <= max_len {
        return trimmed.to_string();
    }
    if max_len <= 3 {
        return trimmed.chars().take(max_len).collect();
    }
    let mut out: String = trimmed.chars().take(max_len - 3).collect();
    out.push_str("...");
    out
}

pub fn summarize_plan_items(items: &[PlanItem], max_items: usize) -> String {
    if items.is_empty() {
        return "no items".to_string();
    }
    let mut parts: Vec<String> = Vec::new();
    for item in items.iter().take(max_items.max(1)) {
        parts.push(item.content.clone());
    }
    let mut summary = parts.join("; ");
    if items.len() > max_items.max(1) {
        summary.push_str(&format!(" (+{} more)", items.len() - max_items.max(1)));
    }
    summary
}
