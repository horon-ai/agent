//! Formatters for `/session`, `/mcp`, `/diff`/`/commit` refusals, and prompt/disconnect notices.

use horon_agent_tool_types::Language;

use crate::git_review::{REVIEW_FILES, Refusal};
use crate::i18n::action_catalog::{self, ActionKey};
use crate::i18n::session_catalog::SessionKey;
use crate::sdk_bridge::{
    McpReport, SessionFileStatus, SessionInfoReport, SessionListingInfo, SessionMessagesInfo, SessionUsageInfo,
};

/// Format a structured `/mcp` reply in `lang`, preserving exact English
/// wording for `Language::En`.
pub fn format_mcp_report(lang: Language, report: &McpReport) -> String {
    let s = |key| crate::i18n::session(lang, key);
    match report {
        McpReport::List(servers) => {
            let mut out = String::from(s(SessionKey::McpServersHeader));
            if servers.is_empty() {
                out.push('\n');
                out.push_str(s(SessionKey::McpNoServers));
            }
            for server in servers {
                let status = if server.enabled {
                    s(SessionKey::McpStatusEnabled)
                } else {
                    s(SessionKey::McpStatusDisabled)
                };
                out.push('\n');
                out.push_str(&server.name);
                out.push_str(" · ");
                out.push_str(&server.transport);
                out.push_str(" · ");
                out.push_str(status);
            }
            out
        }
        McpReport::Probe(probe) => {
            let mut out = s(SessionKey::McpProbeConnected).replace("{name}", &probe.server);
            out.push('\n');
            out.push_str(&s(SessionKey::McpProbeTransport).replace("{transport}", &probe.transport));
            out.push('\n');
            out.push_str(
                &s(SessionKey::McpProbeTools)
                    .replace("{tools}", &probe.tools.to_string())
                    .replace("{count}", &probe.tool_count.to_string()),
            );
            out.push('\n');
            out.push_str(&s(SessionKey::McpProbeResources).replace("{resources}", &probe.resources.to_string()));
            out.push('\n');
            out.push_str(&s(SessionKey::McpProbePrompts).replace("{prompts}", &probe.prompts.to_string()));
            out
        }
    }
}

/// Localize standard prompt/ask withdrawal reasons while preserving unknown
/// caller-supplied text verbatim.
pub fn localize_prompt_reason<'a>(lang: Language, reason: &'a str) -> std::borrow::Cow<'a, str> {
    let key = match reason {
        "the connection was lost" => Some(SessionKey::ReasonConnectionLost),
        "the turn was cancelled" => Some(SessionKey::ReasonTurnCancelled),
        "the turn ended" => Some(SessionKey::ReasonTurnEnded),
        "the turn stopped" => Some(SessionKey::ReasonTurnStopped),
        _ => None,
    };
    match key {
        Some(key) => std::borrow::Cow::Borrowed(crate::i18n::session(lang, key)),
        None => std::borrow::Cow::Borrowed(reason),
    }
}

/// Localize standard disconnect banner sentences while preserving custom or
/// server-supplied messages verbatim.
pub fn localize_disconnect_reason(lang: Language, message: &str) -> String {
    match message {
        "the harness connection closed" => {
            crate::i18n::session(lang, SessionKey::DisconnectConnectionClosed).to_string()
        }
        "the harness bridge stopped" => crate::i18n::session(lang, SessionKey::DisconnectBridgeStopped).to_string(),
        other => match other.strip_prefix("the event stream ended: ") {
            Some(detail) => {
                crate::i18n::session(lang, SessionKey::DisconnectEventStreamEnded).replace("{error}", detail)
            }
            None => other.to_string(),
        },
    }
}

/// Format the `/session` overlay body in `lang`, preserving exact English
/// wording for `Language::En`.
pub fn format_session_info(lang: Language, report: &SessionInfoReport) -> String {
    fn known<'a>(value: Option<&'a str>, unknown: &'static str) -> &'a str {
        value.filter(|v| !v.is_empty()).unwrap_or(unknown)
    }
    let s = |key| crate::i18n::session(lang, key);
    let unknown = crate::i18n::action(lang, ActionKey::StatsUnknown);

    let mut out = String::with_capacity(280);
    out.push_str(s(SessionKey::SessionId));
    out.push_str(": ");
    out.push_str(&report.session_id);
    out.push('\n');

    out.push_str(s(SessionKey::SessionFile));
    out.push_str(": ");
    match &report.file {
        SessionFileStatus::Remote => out.push_str(s(SessionKey::SessionFileRemote)),
        SessionFileStatus::OnDisk(path) => out.push_str(path),
        SessionFileStatus::NotYetWritten(path) => {
            out.push_str(&s(SessionKey::SessionFileNotYetWritten).replace("{path}", path));
        }
    }
    out.push('\n');

    match &report.listing {
        SessionListingInfo::Found {
            title,
            working_dir,
            status,
        } => {
            out.push_str(s(SessionKey::SessionTitle));
            out.push_str(": ");
            out.push_str(known(title.as_deref(), unknown));
            out.push('\n');
            out.push_str(s(SessionKey::SessionFolder));
            out.push_str(": ");
            out.push_str(known(working_dir.as_deref(), unknown));
            out.push('\n');
            out.push_str(s(SessionKey::SessionStatus));
            out.push_str(": ");
            out.push_str(status);
            out.push('\n');
        }
        SessionListingInfo::NotListed => {
            out.push_str(s(SessionKey::SessionTitle));
            out.push_str(": ");
            out.push_str(s(SessionKey::SessionTitleNotListed));
            out.push('\n');
        }
        SessionListingInfo::Error(error) => {
            out.push_str(s(SessionKey::SessionTitle));
            out.push_str(": ");
            out.push_str(&s(SessionKey::SessionTitleListError).replace("{error}", error));
            out.push('\n');
        }
    }

    out.push_str(s(SessionKey::SessionServer));
    out.push_str(": ");
    out.push_str(&report.server);
    out.push_str("\n\n");
    out.push_str(s(SessionKey::SessionProviderHeader));
    out.push('\n');
    out.push_str(s(SessionKey::SessionProviderName));
    out.push_str(": ");
    out.push_str(known(report.provider.as_deref(), unknown));
    out.push('\n');
    out.push_str(s(SessionKey::SessionProviderModel));
    out.push_str(": ");
    out.push_str(known(report.model.as_deref(), unknown));
    out.push('\n');
    if let Some(serving) = report
        .serving_model
        .as_deref()
        .filter(|serving| Some(*serving) != report.model.as_deref())
    {
        out.push_str(s(SessionKey::SessionProviderServedBy));
        out.push_str(": ");
        out.push_str(serving);
        out.push('\n');
    }
    out.push_str(s(SessionKey::SessionProviderEffort));
    out.push_str(": ");
    out.push_str(known(report.effort.as_deref(), unknown));
    out.push('\n');
    out.push_str(s(SessionKey::SessionProviderCredential));
    out.push_str(": ");
    out.push_str(known(report.auth_method.as_deref(), unknown));
    out.push_str("\n\n");

    out.push_str(s(SessionKey::SessionMessagesHeader));
    out.push('\n');
    match &report.messages {
        SessionMessagesInfo::Counts(counts) => {
            out.push_str(s(SessionKey::SessionMessagesUser));
            out.push_str(": ");
            action_catalog::push_grouped(&mut out, counts.user);
            out.push('\n');
            out.push_str(s(SessionKey::SessionMessagesAssistant));
            out.push_str(": ");
            action_catalog::push_grouped(&mut out, counts.assistant);
            out.push('\n');
            out.push_str(s(SessionKey::SessionMessagesToolCalls));
            out.push_str(": ");
            action_catalog::push_grouped(&mut out, counts.tool_calls);
            out.push('\n');
            out.push_str(s(SessionKey::SessionMessagesTotal));
            out.push_str(": ");
            action_catalog::push_grouped(&mut out, counts.total);
            out.push('\n');
        }
        SessionMessagesInfo::Error(error) => {
            out.push_str(&s(SessionKey::SessionMessagesError).replace("{error}", error));
            out.push('\n');
        }
    }

    out.push('\n');
    out.push_str(s(SessionKey::SessionTokensHeader));
    out.push('\n');
    match &report.usage {
        SessionUsageInfo::Report(usage) => action_catalog::push_usage_lines(lang, &mut out, usage),
        SessionUsageInfo::Error(error) => out.push_str(&s(SessionKey::SessionTokensError).replace("{error}", error)),
    }
    out
}

/// Format a `/diff` or `/commit` [`Refusal`] in `lang`, preserving exact
/// English wording for `Language::En`.
pub(crate) fn format_git_refusal(lang: Language, refusal: &Refusal) -> String {
    let s = |key| crate::i18n::session(lang, key);
    match refusal {
        Refusal::RemoteSession => s(SessionKey::GitRefusalRemoteSession).to_string(),
        Refusal::UnknownWorkspace => s(SessionKey::GitRefusalUnknownWorkspace).to_string(),
        Refusal::NotARepository(where_) => s(SessionKey::GitRefusalNotARepository).replace("{where}", where_),
        Refusal::Git(detail) => format!("git: {detail}"),
        Refusal::NothingStaged => s(SessionKey::GitRefusalNothingStaged).to_string(),
        Refusal::TooManyFiles(count) => s(SessionKey::GitRefusalTooManyFiles)
            .replace("{count}", &count.to_string())
            .replace("{max}", &REVIEW_FILES.to_string()),
        Refusal::TooLarge => s(SessionKey::GitRefusalTooLarge).to_string(),
        Refusal::ReviewOpen => s(SessionKey::GitRefusalReviewOpen).to_string(),
        Refusal::NoReview => s(SessionKey::GitRefusalNoReview).to_string(),
        Refusal::Message(why) => why.clone(),
        Refusal::Detached => s(SessionKey::GitRefusalDetached).to_string(),
        Refusal::NotABranch(reference) => s(SessionKey::GitRefusalNotABranch).replace("{reference}", reference),
        Refusal::Hooked(hooks) => s(SessionKey::GitRefusalHooked).replace("{hooks}", &hooks.join(", ")),
        Refusal::Stale { reviewed, moved } => s(SessionKey::GitRefusalStale)
            .replace("{moved}", moved)
            .replace("{reviewed}", reviewed),
    }
}

/// Format localized `/todo` picker label, detail column, and preview lines,
/// preserving exact English strings for `Language::En`.
pub(crate) fn format_todo_row_parts(
    item: &horon_agent_sdk::todo::TodoItem,
    canonical_status: &str,
    lang: Language,
) -> (String, String, Vec<String>) {
    use Language as L;
    let status_word = match (lang, canonical_status) {
        (L::En, other) => other,
        (L::Ko, "pending") => "대기",
        (L::Ko, "in_progress") => "진행 중",
        (L::Ko, "blocked") => "차단됨",
        (L::Ko, "completed") => "완료",
        (L::Ko, "cancelled") => "취소됨",
        (L::Jp, "pending") => "待機中",
        (L::Jp, "in_progress") => "進行中",
        (L::Jp, "blocked") => "ブロック中",
        (L::Jp, "completed") => "完了",
        (L::Jp, "cancelled") => "キャンセル",
        (L::Zh, "pending") => "待处理",
        (L::Zh, "in_progress") => "进行中",
        (L::Zh, "blocked") => "已阻塞",
        (L::Zh, "completed") => "已完成",
        (L::Zh, "cancelled") => "已取消",
        (L::Es, "pending") => "pendiente",
        (L::Es, "in_progress") => "en curso",
        (L::Es, "blocked") => "bloqueado",
        (L::Es, "completed") => "completado",
        (L::Es, "cancelled") => "cancelado",
        (_, other) => other,
    };
    let priority_raw = item.priority.trim();
    let priority_word = match (lang, priority_raw) {
        (L::En, other) => other,
        (L::Ko, "high") => "높음",
        (L::Ko, "medium") => "보통",
        (L::Ko, "low") => "낮음",
        (L::Jp, "high") => "高",
        (L::Jp, "medium") => "中",
        (L::Jp, "low") => "低",
        (L::Zh, "high") => "高",
        (L::Zh, "medium") => "中",
        (L::Zh, "low") => "低",
        (L::Es, "high") => "alta",
        (L::Es, "medium") => "media",
        (L::Es, "low") => "baja",
        (_, other) => other,
    };
    let (untitled, k_status, k_group, k_priority, k_blocker, k_assigned, k_waiting) = match lang {
        L::En => (
            "(untitled)",
            "status",
            "group",
            "priority",
            "blocker",
            "assigned",
            "waiting on",
        ),
        L::Ko => (
            "(제목 없음)",
            "상태",
            "그룹",
            "우선순위",
            "차단 사유",
            "담당",
            "선행 항목",
        ),
        L::Jp => ("(無題)", "状態", "グループ", "優先度", "ブロッカー", "担当", "待機対象"),
        L::Zh => ("(无标题)", "状态", "分组", "优先级", "阻塞原因", "负责人", "等待项"),
        L::Es => (
            "(sin título)",
            "estado",
            "grupo",
            "prioridad",
            "bloqueo",
            "asignado",
            "esperando a",
        ),
    };
    let content = item.content.trim();
    let label = if content.is_empty() {
        if item.id.is_empty() {
            untitled.to_string()
        } else {
            item.id.clone()
        }
    } else {
        content.to_string()
    };
    let mut preview = vec![format!("{k_status}: {status_word}")];
    if let Some(group) = item.group.as_deref().map(str::trim).filter(|group| !group.is_empty()) {
        preview.push(format!("{k_group}: {group}"));
    }
    if !priority_raw.is_empty() {
        preview.push(format!("{k_priority}: {priority_word}"));
    }
    if let Some(blocker) = item.blocker.as_deref().map(str::trim).filter(|note| !note.is_empty()) {
        preview.push(format!("{k_blocker}: {blocker}"));
    }
    if let Some(owner) = item
        .assigned_to
        .as_deref()
        .map(str::trim)
        .filter(|owner| !owner.is_empty())
    {
        preview.push(format!("{k_assigned}: {owner}"));
    }
    if !item.blocked_by.is_empty() {
        preview.push(format!("{k_waiting}: {}", item.blocked_by.join(", ")));
    }
    if !item.id.is_empty() {
        preview.push(format!("id: {}", item.id));
    }
    preview.push(
        crate::i18n::notice(
            lang,
            if canonical_status == "completed" || canonical_status == "cancelled" {
                crate::i18n::NoticeKey::TodoPreviewReopen
            } else {
                crate::i18n::NoticeKey::TodoPreviewMarkDone
            },
        )
        .to_string(),
    );
    let detail = if priority_raw.is_empty() {
        status_word.to_string()
    } else {
        format!("{status_word} · {priority_word}")
    };
    (label, detail, preview)
}

/// Format localized `/jobs` detail column and preview metadata lines,
/// preserving exact English strings for `Language::En`.
pub(crate) fn format_job_detail(kind: &str, lang: Language) -> String {
    let (kind_word, running) = localize_job_words(kind, lang);
    format!("{kind_word} · {running}")
}

/// Format localized `/jobs` preview command, cwd, and metadata lines.
pub(crate) fn format_job_meta_lines(
    kind: &str,
    command: Option<&str>,
    cwd: Option<&str>,
    call_id: &str,
    task_id: &str,
    lang: Language,
) -> Vec<String> {
    use Language as L;
    let (kind_word, running) = localize_job_words(kind, lang);
    let (k_command, k_cwd, k_call, k_task) = match lang {
        L::En => ("command", "cwd", "call", "task"),
        L::Ko => ("명령", "작업 폴더", "호출", "작업"),
        L::Jp => ("コマンド", "作業フォルダ", "呼び出し", "タスク"),
        L::Zh => ("命令", "工作目录", "调用", "任务"),
        L::Es => ("comando", "carpeta", "llamada", "tarea"),
    };
    let mut lines = Vec::with_capacity(3);
    if let Some(command) = command {
        lines.push(format!("{k_command}: {command}"));
    }
    if let Some(cwd) = cwd {
        lines.push(format!("{k_cwd}: {cwd}"));
    }
    lines.push(format!(
        "{kind_word} · {running} · {k_call} {call_id} · {k_task} {task_id}"
    ));
    lines
}

fn localize_job_words(kind: &str, lang: Language) -> (&str, &'static str) {
    use Language as L;
    let kind_word = match (lang, kind) {
        (L::En, other) => other,
        (L::Ko, "terminal") => "터미널",
        (L::Ko, "monitor") => "모니터",
        (L::Jp, "terminal") => "ターミナル",
        (L::Jp, "monitor") => "モニター",
        (L::Zh, "terminal") => "终端",
        (L::Zh, "monitor") => "监控",
        (L::Es, "terminal") => "terminal",
        (L::Es, "monitor") => "monitor",
        (_, other) => other,
    };
    let running = match lang {
        L::En => "running",
        L::Ko => "실행 중",
        L::Jp => "実行中",
        L::Zh => "运行中",
        L::Es => "en ejecución",
    };
    (kind_word, running)
}

#[cfg(test)]
mod tests {
    use super::*;
    use horon_agent_sdk::todo::TodoItem;

    #[test]
    fn todo_and_job_formatters_preserve_english_and_localize_korean() {
        let item = TodoItem {
            id: "t1".to_string(),
            content: "한글 할 일".to_string(),
            status: "in_progress".to_string(),
            priority: "high".to_string(),
            ..TodoItem::default()
        };
        let (en_label, en_detail, en_preview) = format_todo_row_parts(&item, "in_progress", Language::En);
        assert_eq!(en_label, "한글 할 일");
        assert_eq!(en_detail, "in_progress · high");
        assert_eq!(en_preview[0], "status: in_progress");
        assert_eq!(en_preview[1], "priority: high");

        let (_ko_label, ko_detail, ko_preview) = format_todo_row_parts(&item, "in_progress", Language::Ko);
        assert_eq!(ko_detail, "진행 중 · 높음");
        assert_eq!(ko_preview[0], "상태: 진행 중");
        assert_eq!(ko_preview[1], "우선순위: 높음");

        assert_eq!(format_job_detail("terminal", Language::En), "terminal · running");
        assert_eq!(format_job_detail("terminal", Language::Ko), "터미널 · 실행 중");
        assert_eq!(
            format_job_meta_lines("terminal", Some("sleep 5"), Some("/ws"), "bg1", "t1", Language::En),
            vec![
                "command: sleep 5",
                "cwd: /ws",
                "terminal · running · call bg1 · task t1"
            ]
        );
        assert_eq!(
            format_job_meta_lines("terminal", Some("sleep 5"), Some("/ws"), "bg1", "t1", Language::Ko),
            vec![
                "명령: sleep 5",
                "작업 폴더: /ws",
                "터미널 · 실행 중 · 호출 bg1 · 작업 t1"
            ]
        );
    }
}
