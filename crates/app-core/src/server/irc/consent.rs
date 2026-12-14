//! External cross-session IRC authorization, scopes, denial, revocation,
//! fail-closed `ask_bridge` prompts, hosting gate, and external wake budget.
//!
//! Internal messaging (`subagents` parent-child/siblings and same-`swarm_id`
//! sessions) never enters this gate. External messages between independent
//! sessions or separate swarms resolve both sides to their root sessions so
//! children cannot bypass their root's policy or grants.

use super::super::SwarmMember;
use super::local_peers;
use crate::config::IrcExternalPolicy;
use crate::tool::ask_bridge::{self, AskPrompt};
use horon_agent_irc_core::{IrcAuthorizeError, sanitize_identity};
use horon_agent_tool_types::i18n::{AgentTextKey, agent_text, format_irc_consent_question, matches_any_language};
use horon_agent_tool_types::{AskAnswer, AskOption, AskQuestion};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex as StdMutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{oneshot, watch};
use tokio::time::Instant;

const MAX_ROOT_HOPS: usize = 16;
const REPLY_TICKET_TTL: Duration = Duration::from_secs(600);
const PREVIEW_MAX_CHARS: usize = 160;
const LABEL_MAX_CHARS: usize = 64;
const WORKSPACE_MAX_CHARS: usize = 160;

pub(crate) const OPT_ONCE: &str = "Allow once (+ 1 reply)";
pub(crate) const OPT_SESSION: &str = "Allow this session pair";
pub(crate) const OPT_WORKSPACE: &str = "Allow same workspace";
pub(crate) const OPT_ALL: &str = "Allow all external sessions";
pub(crate) const OPT_DENY: &str = "Deny and block this session";

/// Metadata about both parties of an external cross-session IRC send.
pub(crate) struct ExternalAuthRequest {
    pub sender_session_id: String,
    pub sender_root: String,
    pub sender_handle: Option<String>,
    pub sender_workspace: Option<String>,
    pub target_session_id: String,
    pub target_root: String,
    pub target_handle: Option<String>,
    pub target_workspace: Option<String>,
    pub body_preview: String,
}

/// Read-only status snapshot rendered by `/irc status`.
#[derive(Clone, Debug)]
pub(crate) struct ConsentStatusSnapshot {
    pub root_session_id: String,
    pub policy_override: Option<IrcExternalPolicy>,
    pub effective_policy: IrcExternalPolicy,
    pub allowed_peers: Vec<String>,
    pub allowed_workspaces: Vec<String>,
    pub allow_all: bool,
    pub blocked_peers: Vec<String>,
    pub wake_used: usize,
    pub wake_limit: usize,
    pub wake_window_secs: u64,
    pub hosting_blocked: bool,
}

#[derive(Clone, Debug)]
enum PromptOutcome {
    Allowed,
    Denied(String),
    TimedOut(String),
}

#[derive(Default)]
struct ConsentState {
    session_policies: HashMap<String, IrcExternalPolicy>,
    peer_grants: HashSet<(String, String)>,
    workspace_grants: HashMap<String, HashSet<String>>,
    all_grants: HashSet<String>,
    blocked_pairs: HashSet<(String, String)>,
    /// One-shot reply ticket `(replier_root, original_sender_root) -> expiry`.
    reply_tickets: HashMap<(String, String), Instant>,
    /// External auto-wake budget per target root: `(window_start, used)`.
    wake_budgets: HashMap<String, (Instant, usize)>,
    /// Coalesces concurrent interactive prompts for the same `(prompt_root, other_root)`.
    in_flight: HashMap<(String, String), Arc<watch::Sender<Option<PromptOutcome>>>>,
}

/// Process-wide external IRC consent and wake-budget registry.
pub(crate) struct IrcConsentRegistry {
    state: StdMutex<ConsentState>,
}

static REGISTRY: LazyLock<IrcConsentRegistry> = LazyLock::new(|| IrcConsentRegistry {
    state: StdMutex::new(ConsentState::default()),
});

pub(crate) fn registry() -> &'static IrcConsentRegistry {
    &REGISTRY
}

fn ordered_pair(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.to_string(), b.to_string())
    } else {
        (b.to_string(), a.to_string())
    }
}

fn canonical_workspace(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    match std::fs::canonicalize(Path::new(trimmed)) {
        Ok(path) => Some(path.to_string_lossy().into_owned()),
        Err(_) => Some(trimmed.trim_end_matches(['/', '\\']).to_string()),
    }
}

/// Resolve `session_id` to its top root session across both `subagents`
/// (`local_peers`) and `swarm` (`SwarmMember::report_back_to_session_id`).
pub(crate) fn resolve_root_session(session_id: &str, members: Option<&HashMap<String, SwarmMember>>) -> String {
    let mut current = local_peers::local_root_of(session_id);
    if let Some(members) = members {
        for _ in 0..MAX_ROOT_HOPS {
            if let Some(parent) = members
                .get(&current)
                .and_then(|member| member.report_back_to_session_id.as_deref())
            {
                current = local_peers::local_root_of(parent);
            } else {
                break;
            }
        }
    }
    current
}

/// Whether the process's hosting policy forbids cross-session external IRC.
pub(crate) fn hosting_blocks_external_irc() -> Option<String> {
    match crate::hosting::resolve(&crate::hosting::HostingInputs::from_environment()) {
        Ok(policy) if policy.is_shared_worker() => {
            Some("shared-worker hosting forbids cross-session external IRC".to_string())
        }
        Ok(_) => None,
        Err(error) => Some(format!("invalid hosting policy forbids external IRC: {error}")),
    }
}

fn audit_consent(action: &str, sender: &str, target: &str, scope: &str, detail: &str) {
    crate::logging::event_info(
        "IRC_CONSENT",
        vec![
            ("action", action.to_string()),
            ("sender_root", sender.to_string()),
            ("target_root", target.to_string()),
            ("scope", scope.to_string()),
            ("detail", detail.to_string()),
        ],
    );
}

impl IrcConsentRegistry {
    fn lock(&self) -> MutexGuard<'_, ConsentState> {
        match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    pub(crate) fn effective_policy(&self, root_session_id: &str) -> IrcExternalPolicy {
        let default_policy = crate::config::config().irc.external_policy;
        self.lock()
            .session_policies
            .get(root_session_id)
            .copied()
            .unwrap_or(default_policy)
    }

    pub(crate) fn set_policy(&self, root_session_id: &str, policy: Option<IrcExternalPolicy>) {
        let mut state = self.lock();
        match policy {
            Some(policy) => {
                state.session_policies.insert(root_session_id.to_string(), policy);
                audit_consent("policy_set", root_session_id, "-", "session", policy.as_str());
            }
            None => {
                state.session_policies.remove(root_session_id);
                audit_consent("policy_reset", root_session_id, "-", "session", "default");
            }
        }
    }

    pub(crate) fn allow_peer(&self, a_root: &str, b_root: &str) {
        let pair = ordered_pair(a_root, b_root);
        let mut state = self.lock();
        state.blocked_pairs.remove(&pair);
        state.peer_grants.insert(pair);
        audit_consent("allow_peer", a_root, b_root, "session", "granted");
    }

    pub(crate) fn allow_once(&self, sender_root: &str, target_root: &str) {
        let pair = ordered_pair(sender_root, target_root);
        let mut state = self.lock();
        state.blocked_pairs.remove(&pair);
        let expiry = Instant::now() + REPLY_TICKET_TTL;
        state
            .reply_tickets
            .insert((sender_root.to_string(), target_root.to_string()), expiry);
        state
            .reply_tickets
            .insert((target_root.to_string(), sender_root.to_string()), expiry);
        audit_consent("allow_once", sender_root, target_root, "once", "ticket_minted");
    }

    pub(crate) fn allow_workspace(&self, root_session_id: &str, workspace: &str) -> Option<String> {
        let canonical = canonical_workspace(Some(workspace))?;
        let mut state = self.lock();
        state
            .workspace_grants
            .entry(root_session_id.to_string())
            .or_default()
            .insert(canonical.clone());
        audit_consent("allow_workspace", root_session_id, "-", "workspace", &canonical);
        Some(canonical)
    }

    pub(crate) fn allow_all(&self, root_session_id: &str) {
        let mut state = self.lock();
        state.all_grants.insert(root_session_id.to_string());
        audit_consent("allow_all", root_session_id, "*", "all", "granted");
    }

    pub(crate) fn deny_peer(&self, a_root: &str, b_root: &str) {
        let pair = ordered_pair(a_root, b_root);
        let mut state = self.lock();
        state.peer_grants.remove(&pair);
        state.reply_tickets.remove(&(a_root.to_string(), b_root.to_string()));
        state.reply_tickets.remove(&(b_root.to_string(), a_root.to_string()));
        state.blocked_pairs.insert(pair);
        audit_consent("deny", a_root, b_root, "session", "blocked");
    }

    pub(crate) fn revoke_peer(&self, a_root: &str, b_root: &str) -> bool {
        let pair = ordered_pair(a_root, b_root);
        let mut state = self.lock();
        let removed_grant = state.peer_grants.remove(&pair);
        let removed_block = state.blocked_pairs.remove(&pair);
        let removed_ticket_ab = state
            .reply_tickets
            .remove(&(a_root.to_string(), b_root.to_string()))
            .is_some();
        let removed_ticket_ba = state
            .reply_tickets
            .remove(&(b_root.to_string(), a_root.to_string()))
            .is_some();
        let changed = removed_grant || removed_block || removed_ticket_ab || removed_ticket_ba;
        if changed {
            audit_consent("revoke_peer", a_root, b_root, "session", "revoked");
        }
        changed
    }

    pub(crate) fn revoke_workspace(&self, root_session_id: &str, workspace: Option<&str>) -> bool {
        let mut state = self.lock();
        let changed = match workspace.and_then(|ws| canonical_workspace(Some(ws))) {
            Some(canonical) => match state.workspace_grants.get_mut(root_session_id) {
                Some(set) => {
                    let removed = set.remove(&canonical);
                    if set.is_empty() {
                        state.workspace_grants.remove(root_session_id);
                    }
                    removed
                }
                None => false,
            },
            None => state.workspace_grants.remove(root_session_id).is_some(),
        };
        if changed {
            audit_consent("revoke_workspace", root_session_id, "-", "workspace", "revoked");
        }
        changed
    }

    pub(crate) fn revoke_all(&self, root_session_id: &str) -> bool {
        let mut state = self.lock();
        let removed_all = state.all_grants.remove(root_session_id);
        let removed_ws = state.workspace_grants.remove(root_session_id).is_some();
        let before_peers = state.peer_grants.len();
        state
            .peer_grants
            .retain(|(left, right)| left != root_session_id && right != root_session_id);
        let removed_peers = state.peer_grants.len() != before_peers;
        let before_tickets = state.reply_tickets.len();
        state
            .reply_tickets
            .retain(|(left, right), _| left != root_session_id && right != root_session_id);
        let removed_tickets = state.reply_tickets.len() != before_tickets;
        let changed = removed_all || removed_ws || removed_peers || removed_tickets;
        if changed {
            audit_consent("revoke_all", root_session_id, "*", "all", "revoked");
        }
        changed
    }

    /// Whether `sender_root` can currently reach `target_root` without prompting.
    pub(crate) fn is_preauthorized(
        &self,
        sender_root: &str,
        target_root: &str,
        sender_ws: Option<&str>,
        target_ws: Option<&str>,
    ) -> bool {
        if hosting_blocks_external_irc().is_some() {
            return false;
        }
        let default_policy = crate::config::config().irc.external_policy;
        let state = self.lock();
        let pair = ordered_pair(sender_root, target_root);
        if state.blocked_pairs.contains(&pair) {
            return false;
        }
        let now = Instant::now();
        if state
            .reply_tickets
            .get(&(sender_root.to_string(), target_root.to_string()))
            .is_some_and(|expires| *expires > now)
        {
            return true;
        }
        let sender_policy = state
            .session_policies
            .get(sender_root)
            .copied()
            .unwrap_or(default_policy);
        let target_policy = state
            .session_policies
            .get(target_root)
            .copied()
            .unwrap_or(default_policy);
        if matches!(sender_policy, IrcExternalPolicy::Deny) || matches!(target_policy, IrcExternalPolicy::Deny) {
            return state.peer_grants.contains(&pair);
        }
        if has_grant(&state, sender_root, target_root, sender_ws, target_ws) {
            return true;
        }
        matches!(sender_policy, IrcExternalPolicy::Allow) && matches!(target_policy, IrcExternalPolicy::Allow)
    }

    pub(crate) fn is_blocked(&self, a_root: &str, b_root: &str) -> bool {
        let pair = ordered_pair(a_root, b_root);
        self.lock().blocked_pairs.contains(&pair)
    }

    /// Reset external wake budget when the user interacts with `root_session_id`.
    pub(crate) fn note_user_attended(&self, root_session_id: &str) {
        self.lock().wake_budgets.remove(root_session_id);
    }

    /// Snapshot current external IRC consent state for `/irc status`.
    pub(crate) fn status_snapshot(&self, root_session_id: &str) -> ConsentStatusSnapshot {
        let cfg = crate::config::config().irc.clamped();
        let hosting_blocked = hosting_blocks_external_irc().is_some();
        let state = self.lock();
        let policy_override = state.session_policies.get(root_session_id).copied();
        let effective_policy = policy_override.unwrap_or(cfg.external_policy);
        let mut allowed_peers: Vec<String> = state
            .peer_grants
            .iter()
            .filter_map(|(left, right)| {
                if left == root_session_id {
                    Some(right.clone())
                } else if right == root_session_id {
                    Some(left.clone())
                } else {
                    None
                }
            })
            .collect();
        allowed_peers.sort();
        let mut allowed_workspaces: Vec<String> = match state.workspace_grants.get(root_session_id) {
            Some(set) => set.iter().cloned().collect(),
            None => Vec::new(),
        };
        allowed_workspaces.sort();
        let mut blocked_peers: Vec<String> = state
            .blocked_pairs
            .iter()
            .filter_map(|(left, right)| {
                if left == root_session_id {
                    Some(right.clone())
                } else if right == root_session_id {
                    Some(left.clone())
                } else {
                    None
                }
            })
            .collect();
        blocked_peers.sort();
        let now = Instant::now();
        let window = Duration::from_secs(cfg.external_wake_window_secs);
        let wake_used = state
            .wake_budgets
            .get(root_session_id)
            .map(|(started, count)| {
                if now.saturating_duration_since(*started) >= window {
                    0
                } else {
                    *count
                }
            })
            .unwrap_or(0);
        ConsentStatusSnapshot {
            root_session_id: root_session_id.to_string(),
            policy_override,
            effective_policy,
            allowed_peers,
            allowed_workspaces,
            allow_all: state.all_grants.contains(root_session_id),
            blocked_peers,
            wake_used,
            wake_limit: cfg.external_wake_budget,
            wake_window_secs: cfg.external_wake_window_secs,
            hosting_blocked,
        }
    }

    /// Purge every grant, block, policy, ticket, and wake budget referencing `session_id`.
    pub(crate) fn forget_session(&self, session_id: &str) {
        let mut state = self.lock();
        state.session_policies.remove(session_id);
        state.all_grants.remove(session_id);
        state.workspace_grants.remove(session_id);
        state.wake_budgets.remove(session_id);
        state
            .peer_grants
            .retain(|(left, right)| left != session_id && right != session_id);
        state
            .blocked_pairs
            .retain(|(left, right)| left != session_id && right != session_id);
        state
            .reply_tickets
            .retain(|(left, right), _| left != session_id && right != session_id);
        state
            .in_flight
            .retain(|(left, right), _| left != session_id && right != session_id);
    }

    #[cfg(test)]
    pub(crate) fn clear_for_tests(&self) {
        let mut state = self.lock();
        state.session_policies.clear();
        state.peer_grants.clear();
        state.workspace_grants.clear();
        state.all_grants.clear();
        state.blocked_pairs.clear();
        state.reply_tickets.clear();
        state.wake_budgets.clear();
        state.in_flight.clear();
    }

    /// Authorize one external cross-session IRC send, prompting interactively
    /// (fail-closed) when policy requires consent.
    pub(crate) async fn authorize(&self, req: ExternalAuthRequest) -> Result<(), IrcAuthorizeError> {
        if let Some(reason) = hosting_blocks_external_irc() {
            crate::logging::event_info(
                "HOSTED_POLICY",
                vec![
                    ("surface", "irc_external".to_string()),
                    ("sender", req.sender_root.clone()),
                    ("target", req.target_root.clone()),
                    ("reason", reason.clone()),
                ],
            );
            audit_consent(
                "hosting_blocked",
                &req.sender_root,
                &req.target_root,
                "hosting",
                &reason,
            );
            return Err(IrcAuthorizeError::HostingBlocked(reason));
        }

        let cfg = crate::config::config().irc.clamped();
        let pair = ordered_pair(&req.sender_root, &req.target_root);

        let fast_decision = {
            let mut state = self.lock();
            let now = Instant::now();
            state.reply_tickets.retain(|_, expires| *expires > now);

            if state.blocked_pairs.contains(&pair) {
                Some(Err(IrcAuthorizeError::Denied(format!(
                    "external IRC between {} and {} is blocked (run `/irc revoke {}` to clear)",
                    req.sender_root, req.target_root, req.target_root
                ))))
            } else if state
                .reply_tickets
                .remove(&(req.sender_root.clone(), req.target_root.clone()))
                .is_some()
            {
                audit_consent("ticket_used", &req.sender_root, &req.target_root, "once", "consumed");
                Some(Ok(()))
            } else {
                let sender_policy = state
                    .session_policies
                    .get(&req.sender_root)
                    .copied()
                    .unwrap_or(cfg.external_policy);
                let target_policy = state
                    .session_policies
                    .get(&req.target_root)
                    .copied()
                    .unwrap_or(cfg.external_policy);
                let explicitly_granted = has_grant(
                    &state,
                    &req.sender_root,
                    &req.target_root,
                    req.sender_workspace.as_deref(),
                    req.target_workspace.as_deref(),
                );
                if explicitly_granted {
                    Some(Ok(()))
                } else if matches!(sender_policy, IrcExternalPolicy::Deny) {
                    Some(Err(IrcAuthorizeError::Denied(format!(
                        "sender session policy is `deny` (run `/irc allow {}` or `/irc policy ask`)",
                        req.target_root
                    ))))
                } else if matches!(target_policy, IrcExternalPolicy::Deny) {
                    Some(Err(IrcAuthorizeError::Denied(format!(
                        "target session {} has external IRC policy `deny`",
                        req.target_root
                    ))))
                } else if matches!(sender_policy, IrcExternalPolicy::Allow)
                    && matches!(target_policy, IrcExternalPolicy::Allow)
                {
                    Some(Ok(()))
                } else {
                    None
                }
            }
        };

        if let Some(result) = fast_decision {
            result?;
            return self.consume_wake_budget(&req.target_root, &req.sender_root, &cfg);
        }

        // Interactive consent required. Determine which attached root(s) must approve.
        let sender_policy = self.effective_policy(&req.sender_root);
        let target_policy = self.effective_policy(&req.target_root);
        let prompt_roots = select_prompt_roots(&req.sender_root, &req.target_root, sender_policy, target_policy)?;

        for prompt_root in prompt_roots {
            self.prompt_and_record(&prompt_root, &req, Duration::from_secs(cfg.consent_timeout_secs))
                .await?;
        }

        self.consume_wake_budget(&req.target_root, &req.sender_root, &cfg)
    }

    fn consume_wake_budget(
        &self,
        target_root: &str,
        sender_root: &str,
        cfg: &crate::config::IrcConfig,
    ) -> Result<(), IrcAuthorizeError> {
        let now = Instant::now();
        let window = Duration::from_secs(cfg.external_wake_window_secs);
        let mut state = self.lock();
        let entry = state.wake_budgets.entry(target_root.to_string()).or_insert((now, 0));
        if now.saturating_duration_since(entry.0) >= window {
            entry.0 = now;
            entry.1 = 1;
            return Ok(());
        }
        if entry.1 >= cfg.external_wake_budget {
            audit_consent(
                "wake_budget_exceeded",
                sender_root,
                target_root,
                "budget",
                &format!("{}/{}s", cfg.external_wake_budget, cfg.external_wake_window_secs),
            );
            return Err(IrcAuthorizeError::WakeBudgetExceeded {
                limit: cfg.external_wake_budget,
                window_secs: cfg.external_wake_window_secs,
            });
        }
        entry.1 += 1;
        Ok(())
    }

    async fn prompt_and_record(
        &self,
        prompt_root: &str,
        req: &ExternalAuthRequest,
        timeout: Duration,
    ) -> Result<(), IrcAuthorizeError> {
        let other_root = if prompt_root == req.sender_root {
            req.target_root.as_str()
        } else {
            req.sender_root.as_str()
        };
        let key = (prompt_root.to_string(), other_root.to_string());

        // Coalesce concurrent prompts for the same `(prompt_root, other_root)` pair.
        enum Role {
            Owner(Arc<watch::Sender<Option<PromptOutcome>>>),
            Follower(watch::Receiver<Option<PromptOutcome>>),
        }
        let role = {
            let mut state = self.lock();
            if let Some(existing) = state.in_flight.get(&key) {
                Role::Follower(existing.subscribe())
            } else {
                let (tx, _rx) = watch::channel(None);
                let shared = Arc::new(tx);
                state.in_flight.insert(key.clone(), Arc::clone(&shared));
                Role::Owner(shared)
            }
        };

        match role {
            Role::Follower(mut rx) => loop {
                if let Some(outcome) = rx.borrow().clone() {
                    return outcome_to_result(outcome);
                }
                if rx.changed().await.is_err() {
                    return Err(IrcAuthorizeError::ConsentRequired(
                        "external IRC consent prompt closed before answering".to_string(),
                    ));
                }
            },
            Role::Owner(tx) => {
                let outcome = self.run_prompt(prompt_root, req, timeout).await;
                drop(tx.send(Some(outcome.clone())));
                self.lock().in_flight.remove(&key);
                outcome_to_result(outcome)
            }
        }
    }

    async fn run_prompt(&self, prompt_root: &str, req: &ExternalAuthRequest, timeout: Duration) -> PromptOutcome {
        let Some(ask_tx) = ask_bridge::sender_for(prompt_root) else {
            audit_consent(
                "unattended_blocked",
                &req.sender_root,
                &req.target_root,
                "consent",
                "no_client",
            );
            return PromptOutcome::Denied(format!(
                "no interactive client attached to {prompt_root} to approve external IRC; attach a client or run `/irc allow {}`",
                req.target_root
            ));
        };

        let same_workspace = match (
            canonical_workspace(req.sender_workspace.as_deref()),
            canonical_workspace(req.target_workspace.as_deref()),
        ) {
            (Some(a), Some(b)) if a == b => Some(a),
            _ => None,
        };
        let question = build_consent_question(prompt_root, req, same_workspace.as_deref());
        let ask_id = format!("irc-consent-{}", crate::id::new_id("ask"));
        let (response_tx, response_rx) = oneshot::channel::<Vec<AskAnswer>>();
        let _awaiting = ask_bridge::begin_awaiting_answer(prompt_root);

        if ask_tx
            .send(AskPrompt {
                ask_id,
                questions: vec![question],
                response_tx,
                session_id: prompt_root.to_string(),
                // Empty tool_call_id keeps ACP v2 elicitation unbound when prompting
                // a separate or idle session; client_ask skips AskToolCall when empty.
                tool_call_id: String::new(),
            })
            .is_err()
        {
            audit_consent(
                "client_disconnected",
                &req.sender_root,
                &req.target_root,
                "consent",
                "channel_closed",
            );
            return PromptOutcome::Denied(format!(
                "client for {prompt_root} disconnected before answering external IRC consent"
            ));
        }

        let answers = match tokio::time::timeout(timeout, response_rx).await {
            Ok(Ok(answers)) => answers,
            Ok(Err(_)) => {
                audit_consent(
                    "cancelled",
                    &req.sender_root,
                    &req.target_root,
                    "consent",
                    "response_dropped",
                );
                return PromptOutcome::Denied("external IRC consent prompt was cancelled".to_string());
            }
            Err(_) => {
                audit_consent(
                    "timeout",
                    &req.sender_root,
                    &req.target_root,
                    "consent",
                    &format!("{}s", timeout.as_secs()),
                );
                return PromptOutcome::TimedOut(format!(
                    "no external IRC consent reply within {}s (fail-closed)",
                    timeout.as_secs()
                ));
            }
        };

        let answer = answers
            .iter()
            .find(|answer| answer.question_id == "irc_external_consent" || answer.question_id == "q1");
        if answer.is_some_and(|entry| entry.auto_resolved) {
            audit_consent(
                "denied_auto_resolved",
                &req.sender_root,
                &req.target_root,
                "consent",
                "auto_resolved_rejected",
            );
            return PromptOutcome::Denied("external IRC consent cannot be auto-resolved".to_string());
        }
        let selected = answer
            .and_then(|entry| entry.selected.first())
            .map(|value| value.trim());

        match selected {
            Some(s)
                if s == OPT_ONCE || s == "once" || matches_any_language(AgentTextKey::IrcConsentAllowOnceLabel, s) =>
            {
                let expiry = Instant::now() + REPLY_TICKET_TTL;
                let mut state = self.lock();
                state
                    .reply_tickets
                    .insert((req.target_root.clone(), req.sender_root.clone()), expiry);
                audit_consent("allow_once", &req.sender_root, &req.target_root, "once", "approved");
                PromptOutcome::Allowed
            }
            Some(s)
                if s == OPT_SESSION
                    || s == "session"
                    || matches_any_language(AgentTextKey::IrcConsentAllowSessionLabel, s) =>
            {
                self.allow_peer(&req.sender_root, &req.target_root);
                PromptOutcome::Allowed
            }
            Some(s)
                if s == OPT_WORKSPACE
                    || s == "workspace"
                    || matches_any_language(AgentTextKey::IrcConsentAllowWorkspaceLabel, s) =>
            {
                if let Some(ws) = same_workspace.as_deref() {
                    self.allow_workspace(prompt_root, ws);
                    // Also allow the current pair symmetrically so replies flow immediately.
                    self.allow_peer(&req.sender_root, &req.target_root);
                    PromptOutcome::Allowed
                } else {
                    self.allow_peer(&req.sender_root, &req.target_root);
                    PromptOutcome::Allowed
                }
            }
            Some(s) if s == OPT_ALL || s == "all" || matches_any_language(AgentTextKey::IrcConsentAllowAllLabel, s) => {
                self.allow_all(prompt_root);
                PromptOutcome::Allowed
            }
            Some(s) if s == OPT_DENY || s == "deny" || matches_any_language(AgentTextKey::IrcConsentDenyLabel, s) => {
                self.deny_peer(&req.sender_root, &req.target_root);
                PromptOutcome::Denied(format!(
                    "user denied external IRC between {} and {}",
                    req.sender_root, req.target_root
                ))
            }
            _ => {
                audit_consent(
                    "denied_empty",
                    &req.sender_root,
                    &req.target_root,
                    "consent",
                    "empty_or_unknown_selection",
                );
                PromptOutcome::Denied("external IRC consent was not granted".to_string())
            }
        }
    }
}

fn outcome_to_result(outcome: PromptOutcome) -> Result<(), IrcAuthorizeError> {
    match outcome {
        PromptOutcome::Allowed => Ok(()),
        PromptOutcome::Denied(reason) => Err(IrcAuthorizeError::Denied(reason)),
        PromptOutcome::TimedOut(reason) => Err(IrcAuthorizeError::ConsentTimedOut(reason)),
    }
}

fn has_grant(
    state: &ConsentState,
    sender_root: &str,
    target_root: &str,
    sender_ws: Option<&str>,
    target_ws: Option<&str>,
) -> bool {
    let pair = ordered_pair(sender_root, target_root);
    if state.peer_grants.contains(&pair) {
        return true;
    }
    if state.all_grants.contains(sender_root) || state.all_grants.contains(target_root) {
        return true;
    }
    if let (Some(left_ws), Some(right_ws)) = (canonical_workspace(sender_ws), canonical_workspace(target_ws))
        && left_ws == right_ws
        && (state
            .workspace_grants
            .get(sender_root)
            .is_some_and(|set| set.contains(&left_ws))
            || state
                .workspace_grants
                .get(target_root)
                .is_some_and(|set| set.contains(&right_ws)))
    {
        return true;
    }
    false
}

fn select_prompt_roots(
    sender_root: &str,
    target_root: &str,
    sender_policy: IrcExternalPolicy,
    target_policy: IrcExternalPolicy,
) -> Result<Vec<String>, IrcAuthorizeError> {
    let sender_attached = ask_bridge::sender_for(sender_root).is_some();
    let target_attached = ask_bridge::sender_for(target_root).is_some();

    if matches!(target_policy, IrcExternalPolicy::Confirm) {
        if !target_attached {
            return Err(IrcAuthorizeError::ConsentRequired(format!(
                "target session {target_root} requires confirmation (`confirm` policy) but has no attached client; run `/irc allow {sender_root}` in {target_root}"
            )));
        }
        let mut roots = Vec::with_capacity(2);
        if matches!(sender_policy, IrcExternalPolicy::Confirm) && sender_attached && sender_root != target_root {
            roots.push(sender_root.to_string());
        }
        roots.push(target_root.to_string());
        return Ok(roots);
    }

    if sender_attached {
        return Ok(vec![sender_root.to_string()]);
    }
    if target_attached {
        return Ok(vec![target_root.to_string()]);
    }
    Err(IrcAuthorizeError::ConsentRequired(format!(
        "no interactive client attached to approve external IRC between {sender_root} and {target_root}; attach a client or run `/irc allow {target_root}`"
    )))
}

fn build_consent_question(prompt_root: &str, req: &ExternalAuthRequest, same_workspace: Option<&str>) -> AskQuestion {
    let lang = crate::i18n::effective_language_for_session(prompt_root);
    let sender_label = format_party(
        &req.sender_session_id,
        req.sender_handle.as_deref(),
        req.sender_workspace.as_deref(),
    );
    let target_label = format_party(
        &req.target_session_id,
        req.target_handle.as_deref(),
        req.target_workspace.as_deref(),
    );
    let sender_cwd = req
        .sender_workspace
        .as_deref()
        .map(|ws| sanitize_identity(ws, WORKSPACE_MAX_CHARS))
        .filter(|ws| !ws.is_empty())
        .unwrap_or_else(|| "-".to_string());
    let preview = sanitize_identity(&req.body_preview, PREVIEW_MAX_CHARS);
    let preview_suffix = if preview.is_empty() {
        String::new()
    } else {
        format!("\nPreview: \"{preview}\"")
    };
    let prompt = if lang == horon_agent_tool_types::Language::En {
        let direction = if prompt_root == req.sender_root {
            format!("Allow this session ({sender_label}) to send an external IRC message to {target_label}?")
        } else {
            format!("Allow external session {sender_label} to message this session ({target_label})?")
        };
        format!("{direction}{preview_suffix}")
    } else {
        format_irc_consent_question(lang, &sender_label, &sender_cwd, &target_label, &preview_suffix)
    };

    let mut options = vec![
        AskOption {
            label: agent_text(lang, AgentTextKey::IrcConsentAllowOnceLabel).to_string(),
            description: Some(agent_text(lang, AgentTextKey::IrcConsentAllowOnceDesc).to_string()),
        },
        AskOption {
            label: agent_text(lang, AgentTextKey::IrcConsentAllowSessionLabel).to_string(),
            description: Some(agent_text(lang, AgentTextKey::IrcConsentAllowSessionDesc).to_string()),
        },
    ];
    if let Some(ws) = same_workspace {
        let clean_ws = sanitize_identity(ws, WORKSPACE_MAX_CHARS);
        options.push(AskOption {
            label: agent_text(lang, AgentTextKey::IrcConsentAllowWorkspaceLabel).to_string(),
            description: Some(format!(
                "{} ({clean_ws})",
                agent_text(lang, AgentTextKey::IrcConsentAllowWorkspaceDesc)
            )),
        });
    }
    options.push(AskOption {
        label: agent_text(lang, AgentTextKey::IrcConsentAllowAllLabel).to_string(),
        description: Some(agent_text(lang, AgentTextKey::IrcConsentAllowAllDesc).to_string()),
    });
    options.push(AskOption {
        label: agent_text(lang, AgentTextKey::IrcConsentDenyLabel).to_string(),
        description: Some(agent_text(lang, AgentTextKey::IrcConsentDenyDesc).to_string()),
    });

    AskQuestion {
        id: Some("irc_external_consent".to_string()),
        question: prompt,
        header: Some(agent_text(lang, AgentTextKey::IrcConsentHeader).to_string()),
        options,
        recommended: None,
        multi: false,
    }
}

fn format_party(session_id: &str, handle: Option<&str>, workspace: Option<&str>) -> String {
    let clean_id = sanitize_identity(session_id, LABEL_MAX_CHARS);
    let name = match handle.map(|value| sanitize_identity(value, LABEL_MAX_CHARS)) {
        Some(clean_handle) if !clean_handle.is_empty() => format!("{clean_handle} ({clean_id})"),
        _ => clean_id,
    };
    match workspace.map(|value| sanitize_identity(value, WORKSPACE_MAX_CHARS)) {
        Some(clean_ws) if !clean_ws.is_empty() => format!("{name} @ {clean_ws}"),
        _ => name,
    }
}
