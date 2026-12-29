//! Plan mode: a session-scoped read-only state.
//!
//! While a session is planning, only calls whose declared effects carry no
//! barrier bit may run. The state lives in a process-global map keyed by
//! session id, not on `Registry`: `Registry::Clone` builds a fresh
//! `CompactionManager` per clone, so a registry field would be copied into every
//! per-call and per-subagent clone instead of following the session.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex, OnceLock};

use horon_agent_tool_types::Language;

use crate::tool::ToolEffects;

static UNATTENDED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);
static RUN_SCOPED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

/// Mark `session_id` as a one-shot `--plan` run whose transitions stay in
/// memory and must never create or overwrite an existing persisted plan record.
pub fn mark_run_scoped(session_id: &str) {
    RUN_SCOPED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(session_id.to_string());
}

pub(super) fn is_run_scoped(session_id: &str) -> bool {
    RUN_SCOPED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .contains(session_id)
}

/// The caller opted this session into approving the plan it submits, with no
/// one answering the queued request. Plan mode, the read-only state and the
/// approval policy are unchanged; only the answer is given up front.
pub fn allow_unattended_approval(session_id: &str) {
    UNATTENDED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(session_id.to_string());
}

/// With the opt-in, answer the plan just submitted as approved, exactly as
/// `/plan approve` would. Returns the plan, or `None` for a session that did not opt in.
pub fn approve_if_opted_in(session_id: &str) -> anyhow::Result<Option<SubmittedPlan>> {
    let opted_in = UNATTENDED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .contains(session_id);
    let Some(plan) = pending_plan(session_id).filter(|_| opted_in) else {
        return Ok(None);
    };
    crate::tool::ambient::shared_safety_system().record_decision(
        &plan.request_id,
        true,
        "approve_plan_flag",
        Some("Approved with --approve-plan".to_string()),
    )?;
    // The decision notifier may already have applied it; the call is idempotent.
    approve_pending_plan(session_id);
    Ok(Some(plan))
}

/// Where a session is in the plan-mode state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanState {
    /// Plan mode is not in use: every call runs as it does today.
    Off,
    /// Read-only: the model is working out a plan.
    Planning,
    /// Read-only: a plan was submitted and the user has not decided yet.
    PendingApproval,
    /// The plan was approved, so effects are allowed again.
    Approved,
}

impl PlanState {
    /// Stable name used in session replay events.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Planning => "planning",
            Self::PendingApproval => "pending_approval",
            Self::Approved => "approved",
        }
    }

    /// Parse a name written by [`Self::as_str`].
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "off" => Some(Self::Off),
            "planning" => Some(Self::Planning),
            "pending_approval" => Some(Self::PendingApproval),
            "approved" => Some(Self::Approved),
            _ => None,
        }
    }

    /// Whether this state refuses calls that carry a barrier effect.
    pub fn is_read_only(self) -> bool {
        matches!(self, Self::Planning | Self::PendingApproval)
    }
}

/// A plan the model submitted and the user has not answered yet.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SubmittedPlan {
    /// Permission request that carries the approval.
    pub request_id: String,
    /// The plan text, verbatim.
    pub text: String,
    /// Files the plan intends to touch.
    pub files: Vec<String>,
}

static PLAN_STATES: OnceLock<Mutex<HashMap<String, PlanState>>> = OnceLock::new();
static PENDING_PLANS: OnceLock<Mutex<HashMap<String, SubmittedPlan>>> = OnceLock::new();
static APPROVED_PLANS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn states() -> &'static Mutex<HashMap<String, PlanState>> {
    PLAN_STATES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn pending_plans() -> &'static Mutex<HashMap<String, SubmittedPlan>> {
    PENDING_PLANS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn approved_plans() -> &'static Mutex<HashMap<String, String>> {
    APPROVED_PLANS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The session's current state; a session with no entry is [`PlanState::Off`].
pub fn state_for(session_id: &str) -> PlanState {
    states()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(session_id)
        .copied()
        .unwrap_or(PlanState::Off)
}

/// Set the session's state. [`PlanState::Off`] removes the entry rather than
/// storing it, so the map only holds sessions that are actually planning.
pub fn set_state(session_id: &str, state: PlanState) {
    let mut states = states().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if state == PlanState::Off {
        states.remove(session_id);
    } else {
        states.insert(session_id.to_string(), state);
    }
    drop(states);
    keep::update(session_id);
}

/// Forget everything recorded for `session_id`: the state, a plan awaiting an
/// answer, and the plan text pinned by an earlier approval.
pub fn clear_state(session_id: &str) {
    states()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(session_id);
    pending_plans()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(session_id);
    approved_plans()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(session_id);
    UNATTENDED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(session_id);
    RUN_SCOPED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(session_id);
}

/// Record a submitted plan that is waiting for the user's answer.
pub fn record_submission(session_id: &str, plan: SubmittedPlan) {
    let changed = {
        let mut plans = pending_plans().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        plans.insert(session_id.to_string(), plan.clone()).as_ref() != Some(&plan)
    };
    if changed && state_for(session_id) == PlanState::PendingApproval {
        keep::update(session_id);
    }
}

/// Drop the pending plan without touching the state.
///
/// Used to roll back a submission whose approval request could not be queued: the
/// plan was recorded before the enqueue so that a parked session always has one,
/// and that record has to go if the enqueue never happened.
pub fn clear_submission(session_id: &str) {
    pending_plans()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(session_id);
}

/// The plan this session submitted and the user has not answered yet.
pub fn pending_plan(session_id: &str) -> Option<SubmittedPlan> {
    pending_plans().lock().ok()?.get(session_id).cloned()
}

/// Approve the pending plan: pin its text for the rest of the session and
/// reopen writes.
pub fn approve_pending_plan(session_id: &str) -> Option<SubmittedPlan> {
    let plan = pending_plans().lock().ok()?.remove(session_id)?;
    approved_plans()
        .lock()
        .ok()?
        .insert(session_id.to_string(), plan.text.clone());
    set_state(session_id, PlanState::Approved);
    Some(plan)
}

/// Reject the pending plan: drop it and go back to planning, still read-only,
/// so the model revises instead of proceeding.
pub fn reject_pending_plan(session_id: &str) -> Option<SubmittedPlan> {
    let plan = pending_plans().lock().ok()?.remove(session_id)?;
    set_state(session_id, PlanState::Planning);
    Some(plan)
}

/// The approved plan pinned for this session, if any.
pub fn approved_plan(session_id: &str) -> Option<String> {
    approved_plans().lock().ok()?.get(session_id).cloned()
}

/// Apply an approval decision that arrived through the permission queue rather
/// than through `/plan`.
///
/// The decision names only a request id, so the owning session is found by
/// looking for the submission that request carries. Returns the session whose
/// state moved.
pub fn observe_decision(request_id: &str, approved: bool) -> Option<String> {
    let session_id = pending_plans()
        .lock()
        .ok()?
        .iter()
        .find(|(_, plan)| plan.request_id == request_id)
        .map(|(session, _)| session.clone())?;
    if approved {
        approve_pending_plan(&session_id).map(|_| session_id)
    } else {
        reject_pending_plan(&session_id).map(|_| session_id)
    }
}

/// Whether a call declaring `effects` may run in this session's current state.
///
/// The read-only states allow exactly what [`ToolEffects::parallel_safe`]
/// allows. A tool that declares nothing is refused, because the trait default
/// is a write barrier.
pub fn allows_effects(session_id: &str, effects: ToolEffects) -> bool {
    match state_for(session_id) {
        PlanState::Off | PlanState::Approved => true,
        PlanState::Planning | PlanState::PendingApproval => effects.parallel_safe(),
    }
}

/// The refusal shown to the model when plan mode blocks a call: what was
/// refused, why, and the two ways out.
pub fn block_message(tool: &str) -> String {
    format!(
        "Tool '{tool}' was refused: plan mode is read-only right now, so no call may write a \
         file, append to one, or start a process.\n\n\
         This call did not run and nothing changed. Read-only calls (file reads, searches, \
         network fetches) still work.\n\n\
         To proceed, either submit the plan for the user's approval, or leave plan mode. \
         Retrying the same call changes nothing."
    )
}

/// Move a session to `state` and record the transition on its replay timeline.
pub fn transition(session: &mut crate::session::Session, state: PlanState) {
    set_state(&session.id, state);
    session.record_plan_mode_event(state.as_str().to_string());
}

/// Shown when a command needs plan mode but `[tools] plan_mode` is off.
fn plan_mode_disabled(lang: Language) -> &'static str {
    match lang {
        Language::En => {
            "Plan mode is off for this runtime. Set `plan_mode = true` under `[tools]` in config.toml first."
        }
        Language::Ko => {
            "이 런타임에서는 계획 모드가 꺼져 있습니다. 먼저 config.toml의 `[tools]` 아래에 `plan_mode = true`를 설정하세요."
        }
        Language::Jp => {
            "このランタイムではプランモードが無効です。先に config.toml の `[tools]` で `plan_mode = true` を設定してください。"
        }
        Language::Zh => "当前运行时已关闭计划模式。请先在 config.toml 的 `[tools]` 下设置 `plan_mode = true`。",
        Language::Es => {
            "El modo plan está desactivado en este entorno. Configura `plan_mode = true` en `[tools]` dentro de config.toml primero."
        }
    }
}

fn plan_usage(lang: Language) -> &'static str {
    match lang {
        Language::En => "Usage: /plan [on|off|status|review|approve|reject [reason]]",
        Language::Ko => "사용법: /plan [on|off|status|review|approve|reject [사유]]",
        Language::Jp => "使い方: /plan [on|off|status|review|approve|reject [理由]]",
        Language::Zh => "用法: /plan [on|off|status|review|approve|reject [原因]]",
        Language::Es => "Uso: /plan [on|off|status|review|approve|reject [motivo]]",
    }
}

/// Whether `/plan <args>` mutates session plan state rather than only reading
/// status or reviewing a pending plan.
pub fn command_mutates_state(args: &[String]) -> bool {
    matches!(
        args.first().map(|arg| arg.trim().to_ascii_lowercase()).as_deref(),
        Some("on" | "enable" | "enabled" | "off" | "disable" | "disabled" | "approve" | "reject")
    )
}

/// `/plan` and its arguments, executed through the existing slash-command channel.
pub fn command(session_id: &str, args: &[String]) -> anyhow::Result<(serde_json::Value, String)> {
    use anyhow::bail;

    let lang = crate::i18n::effective_language_for_session(session_id);
    let enabled = crate::config::config().tools.plan_mode;
    let action = args.first().map(|arg| arg.trim().to_ascii_lowercase());
    if action.as_deref() != Some("reject") && args.len() > 1 {
        bail!("{}", plan_usage(lang));
    }
    match action.as_deref() {
        None | Some("status") | Some("show") => Ok((snapshot(session_id, enabled), report(session_id, enabled, lang))),
        Some("on") | Some("enable") | Some("enabled") => {
            if !enabled {
                bail!("{}", plan_mode_disabled(lang));
            }
            set_state(session_id, PlanState::Planning);
            Ok((snapshot(session_id, enabled), report(session_id, enabled, lang)))
        }
        Some("off") | Some("disable") | Some("disabled") => {
            clear_state(session_id);
            Ok((snapshot(session_id, enabled), report(session_id, enabled, lang)))
        }
        Some("review") => {
            // Read-only: the review reads the pending plan and records no decision.
            let Some(plan) = pending_plan(session_id) else {
                bail!(
                    "{}",
                    match lang {
                        Language::En => {
                            "No plan is waiting for approval in this session. Call submit_plan first, then review."
                        }
                        Language::Ko => {
                            "이 세션에 승인을 기다리는 계획이 없습니다. 먼저 submit_plan을 호출한 뒤 검토하세요."
                        }
                        Language::Jp => {
                            "このセッションに承認待ちのプランはありません。先に submit_plan を呼び出してから確認してください。"
                        }
                        Language::Zh => "此会话中没有等待审批的计划。请先调用 submit_plan，然后再审查。",
                        Language::Es => {
                            "No hay ningún plan esperando aprobación en esta sesión. Llama primero a submit_plan y luego revisa."
                        }
                    }
                );
            };
            let review = crate::plan_review::review(&plan);
            let mut data = snapshot(session_id, enabled);
            data["review"] = serde_json::to_value(&review)?;
            Ok((data, crate::plan_review::render_in(&review, lang)))
        }
        Some("approve") => {
            if !enabled {
                bail!("{}", plan_mode_disabled(lang));
            }
            let Some(plan) = approve_pending_plan(session_id) else {
                bail!(
                    "{}",
                    match lang {
                        Language::En => {
                            "No plan is waiting for approval in this session. Call submit_plan first, then approve."
                        }
                        Language::Ko => {
                            "이 세션에 승인을 기다리는 계획이 없습니다. 먼저 submit_plan을 호출한 뒤 승인하세요."
                        }
                        Language::Jp => {
                            "このセッションに承認待ちのプランはありません。先に submit_plan を呼び出してから承認してください。"
                        }
                        Language::Zh => "此会话中没有等待审批的计划。请先调用 submit_plan，然后再批准。",
                        Language::Es => {
                            "No hay ningún plan esperando aprobación en esta sesión. Llama primero a submit_plan y luego aprueba."
                        }
                    }
                );
            };
            // Best effort: the queued request is answered so it does not linger
            // until its wait window closes. The plan itself is already approved.
            let _ = crate::tool::ambient::shared_safety_system().record_decision(
                &plan.request_id,
                true,
                "plan_command",
                Some("Approved with /plan approve".to_string()),
            );
            let chars = plan.text.chars().count();
            let message = match lang {
                Language::En => {
                    format!("Approved the plan. {chars} characters are now pinned as this session's execution context.")
                }
                Language::Ko => format!("계획을 승인했습니다. {chars}자가 이 세션의 실행 컨텍스트로 고정되었습니다."),
                Language::Jp => {
                    format!(
                        "プランを承認しました。{chars} 文字がこのセッションの実行コンテキストとして固定されました。"
                    )
                }
                Language::Zh => format!("已批准计划。已将 {chars} 个字符固定为此会话的执行上下文。"),
                Language::Es => format!(
                    "Plan aprobado. {chars} caracteres quedaron fijados como contexto de ejecución de esta sesión."
                ),
            };
            Ok((snapshot(session_id, enabled), message))
        }
        Some("reject") => {
            let reason = args[1..]
                .iter()
                .map(|part| part.trim())
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let Some(plan) = reject_pending_plan(session_id) else {
                bail!(
                    "{}",
                    match lang {
                        Language::En => "No plan is waiting for approval in this session. Nothing was rejected.",
                        Language::Ko => "이 세션에 승인을 기다리는 계획이 없습니다. 거부된 내용이 없습니다.",
                        Language::Jp => "このセッションに承認待ちのプランはありません。却下された内容はありません。",
                        Language::Zh => "此会话中没有等待审批的计划。未拒绝任何内容。",
                        Language::Es => "No hay ningún plan esperando aprobación en esta sesión. No se rechazó nada.",
                    }
                );
            };
            let decision_note = if reason.is_empty() {
                "Rejected with /plan reject".to_string()
            } else {
                format!("Rejected with /plan reject: {reason}")
            };
            let _ = crate::tool::ambient::shared_safety_system().record_decision(
                &plan.request_id,
                false,
                "plan_command",
                Some(decision_note),
            );
            let mut data = snapshot(session_id, enabled);
            if !reason.is_empty() {
                data["rejection_reason"] = serde_json::Value::String(reason.clone());
            }
            let message = if reason.is_empty() {
                match lang {
                    Language::En => {
                        "Rejected the plan. The session is still read-only, so the next plan can be submitted."
                            .to_string()
                    }
                    Language::Ko => {
                        "계획을 거부했습니다. 이 세션은 여전히 읽기 전용이므로 수정한 계획을 다시 제출할 수 있습니다."
                            .to_string()
                    }
                    Language::Jp => {
                        "プランを却下しました。このセッションは引き続き読み取り専用なので、修正したプランを再提出できます。"
                            .to_string()
                    }
                    Language::Zh => "已拒绝计划。当前会话仍为只读状态，可以提交修订后的计划。".to_string(),
                    Language::Es => {
                        "Plan rechazado. La sesión sigue en modo de solo lectura para poder enviar el siguiente plan."
                            .to_string()
                    }
                }
            } else {
                match lang {
                    Language::En => format!(
                        "Rejected the plan ({reason}). The session is still read-only, so the next plan can be submitted."
                    ),
                    Language::Ko => format!(
                        "계획을 거부했습니다 ({reason}). 이 세션은 여전히 읽기 전용이므로 수정한 계획을 다시 제출할 수 있습니다."
                    ),
                    Language::Jp => format!(
                        "プランを却下しました（{reason}）。このセッションは引き続き読み取り専用なので、修正したプランを再提出できます。"
                    ),
                    Language::Zh => format!("已拒绝计划（{reason}）。当前会话仍为只读状态，可以提交修订后的计划。"),
                    Language::Es => format!(
                        "Plan rechazado ({reason}). La sesión sigue en modo de solo lectura para poder enviar el siguiente plan."
                    ),
                }
            };
            Ok((data, message))
        }
        Some(other) => bail!(
            "{}",
            match lang {
                Language::En =>
                    format!("Unknown /plan action '{other}'. Expected on, off, status, review, approve, or reject."),
                Language::Ko => format!(
                    "알 수 없는 /plan 동작 '{other}'입니다. on, off, status, review, approve, reject 중 하나를 사용하세요."
                ),
                Language::Jp => format!(
                    "不明な /plan アクション '{other}' です。on, off, status, review, approve, reject のいずれかを指定してください。"
                ),
                Language::Zh =>
                    format!("未知的 /plan 操作 '{other}'。请使用 on、off、status、review、approve 或 reject。"),
                Language::Es =>
                    format!("Acción de /plan desconocida '{other}'. Usa on, off, status, review, approve o reject."),
            }
        ),
    }
}

fn snapshot(session_id: &str, enabled: bool) -> serde_json::Value {
    let state = state_for(session_id);
    let pending = pending_plan(session_id);
    let approved = approved_plan(session_id);
    serde_json::json!({
        "enabled": enabled,
        "state": state.as_str(),
        "read_only": state.is_read_only(),
        "pending_request_id": pending.as_ref().map(|plan| plan.request_id.clone()),
        "pending_plan_chars": pending.as_ref().map(|plan| plan.text.chars().count()),
        "pending_files": pending.as_ref().map(|plan| plan.files.clone()),
        "approved_plan_chars": approved.as_ref().map(|text| text.chars().count()),
    })
}

fn report(session_id: &str, enabled: bool, lang: Language) -> String {
    let state = state_for(session_id);
    let pending = pending_plan(session_id);
    let approved = approved_plan(session_id);
    let mut report = if !enabled {
        match lang {
            Language::En => format!(
                "Plan mode is disabled for this runtime. This session is '{}'.",
                state.as_str()
            ),
            Language::Ko => format!(
                "이 런타임에서는 계획 모드가 비활성화되어 있습니다. 이 세션 상태는 '{}'입니다.",
                state.as_str()
            ),
            Language::Jp => format!(
                "このランタイムではプランモードが無効です。このセッションの状態は '{}' です。",
                state.as_str()
            ),
            Language::Zh => format!("当前运行时未启用计划模式。此会话状态为 '{}'。", state.as_str()),
            Language::Es => format!(
                "El modo plan está desactivado en este entorno. Esta sesión está en '{}'.",
                state.as_str()
            ),
        }
    } else {
        match (lang, state) {
            (Language::En, PlanState::Off) => "Plan mode is off for this session.".to_string(),
            (Language::En, PlanState::Planning) => {
                "Plan mode is active for this session ('planning') and read-only: writes and process launches are refused."
                    .to_string()
            }
            (Language::En, PlanState::PendingApproval) => {
                "Plan mode is waiting for approval in this session ('pending_approval') and read-only: writes and process launches are refused."
                    .to_string()
            }
            (Language::En, PlanState::Approved) => {
                "Plan mode is approved for this session ('approved'): writes and process launches are allowed."
                    .to_string()
            }
            (Language::Ko, PlanState::Off) => "이 세션의 계획 모드가 꺼져 있습니다 ('off').".to_string(),
            (Language::Ko, PlanState::Planning) => {
                "이 세션의 계획 모드가 켜져 있습니다 ('planning', 읽기 전용: 파일 쓰기와 프로세스 실행이 차단됩니다)."
                    .to_string()
            }
            (Language::Ko, PlanState::PendingApproval) => {
                "이 세션의 계획이 승인을 기다리고 있습니다 ('pending_approval', 읽기 전용: 파일 쓰기와 프로세스 실행이 차단됩니다)."
                    .to_string()
            }
            (Language::Ko, PlanState::Approved) => {
                "이 세션의 계획이 승인되었습니다 ('approved': 파일 쓰기와 프로세스 실행이 허용됩니다).".to_string()
            }
            (Language::Jp, PlanState::Off) => "このセッションのプランモードはオフです（'off'）。".to_string(),
            (Language::Jp, PlanState::Planning) => {
                "このセッションはプランモード中（'planning'、読み取り専用: 書き込みとプロセス起動は拒否されます）です。"
                    .to_string()
            }
            (Language::Jp, PlanState::PendingApproval) => {
                "このセッションはプラン承認待ち（'pending_approval'、読み取り専用: 書き込みとプロセス起動は拒否されます）です。"
                    .to_string()
            }
            (Language::Jp, PlanState::Approved) => {
                "このセッションのプランは承認済みです（'approved': 書き込みとプロセス起動が許可されます）。".to_string()
            }
            (Language::Zh, PlanState::Off) => "此会话已关闭计划模式（'off'）。".to_string(),
            (Language::Zh, PlanState::Planning) => {
                "此会话正处于计划模式（'planning'，只读：拒绝写入与启动进程）。".to_string()
            }
            (Language::Zh, PlanState::PendingApproval) => {
                "此会话的计划正在等待审批（'pending_approval'，只读：拒绝写入与启动进程）。".to_string()
            }
            (Language::Zh, PlanState::Approved) => {
                "此会话的计划已获批准（'approved'：允许写入与启动进程）。".to_string()
            }
            (Language::Es, PlanState::Off) => "El modo plan está desactivado en esta sesión ('off').".to_string(),
            (Language::Es, PlanState::Planning) => {
                "El modo plan está activo en esta sesión ('planning', solo lectura: se rechazan escrituras y procesos)."
                    .to_string()
            }
            (Language::Es, PlanState::PendingApproval) => {
                "El plan de esta sesión espera aprobación ('pending_approval', solo lectura: se rechazan escrituras y procesos)."
                    .to_string()
            }
            (Language::Es, PlanState::Approved) => {
                "El plan de esta sesión fue aprobado ('approved': se permiten escrituras y procesos).".to_string()
            }
        }
    };
    if let Some(plan) = pending {
        let chars = plan.text.chars().count();
        let files = plan.files.len();
        let line = match lang {
            Language::En => format!(
                "\n\nWaiting for an answer: request {} carries {chars} characters of plan text for {files} file(s). Use `/plan approve` or `/plan reject [reason]`.",
                plan.request_id
            ),
            Language::Ko => format!(
                "\n\n응답 대기 중: 요청 {}에 계획 본문 {chars}자, 파일 {files}개가 제출되어 있습니다. `/plan approve` 또는 `/plan reject [사유]`를 실행하세요.",
                plan.request_id
            ),
            Language::Jp => format!(
                "\n\n応答待ち: リクエスト {} にプラン本文 {chars} 文字・ファイル {files} 件が提出されています。`/plan approve` または `/plan reject [理由]` を実行してください。",
                plan.request_id
            ),
            Language::Zh => format!(
                "\n\n等待回复：请求 {} 包含 {chars} 字计划文本和 {files} 个文件。请使用 `/plan approve` 或 `/plan reject [原因]`。",
                plan.request_id
            ),
            Language::Es => format!(
                "\n\nEsperando respuesta: la solicitud {} contiene {chars} caracteres de plan para {files} archivo(s). Usa `/plan approve` o `/plan reject [motivo]`.",
                plan.request_id
            ),
        };
        report.push_str(&line);
    }
    if let Some(text) = approved {
        let chars = text.chars().count();
        let line = match lang {
            Language::En => {
                format!("\n\nAn approved plan of {chars} characters is pinned as this session's execution context.")
            }
            Language::Ko => format!("\n\n승인된 계획 {chars}자가 이 세션의 실행 컨텍스트로 고정되어 있습니다."),
            Language::Jp => {
                format!(
                    "\n\n承認済みのプラン（{chars} 文字）がこのセッションの実行コンテキストとして固定されています。"
                )
            }
            Language::Zh => format!("\n\n已批准的 {chars} 字计划已固定为此会话的执行上下文。"),
            Language::Es => {
                format!(
                    "\n\nUn plan aprobado de {chars} caracteres está fijado como contexto de ejecución de esta sesión."
                )
            }
        };
        report.push_str(&line);
    }
    report
}

mod keep;
pub use keep::save;
pub(crate) use keep::{inherit, restore};

#[cfg(test)]
#[path = "plan_mode_tests.rs"]
mod tests;
