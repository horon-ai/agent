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
        McpReport::List { servers, unusable } => {
            let mut out = String::from(s(SessionKey::McpServersHeader));
            if servers.is_empty() {
                out.push('\n');
                out.push_str(s(SessionKey::McpNoServers));
            }
            for server in servers {
                let status = match server.connection.as_deref() {
                    _ if !server.enabled => s(SessionKey::McpStatusDisabled),
                    Some("connected") => s(SessionKey::McpStatusConnected),
                    Some("connecting") => s(SessionKey::McpStatusConnecting),
                    Some("failed") => s(SessionKey::McpStatusFailed),
                    _ => s(SessionKey::McpStatusEnabled),
                };
                out.push('\n');
                out.push_str(&server.name);
                out.push_str(" · ");
                out.push_str(&server.transport);
                out.push_str(" · ");
                out.push_str(&status.replace("{name}", &server.name));
            }
            for (path, reason) in unusable {
                out.push('\n');
                out.push_str(
                    &s(SessionKey::McpFileNotUsed)
                        .replace("{path}", path)
                        .replace("{reason}", reason),
                );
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
            out.push_str(&localize_session_status(lang, status));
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

/// Localize canonical todo statuses (`pending`, `in_progress`, `blocked`,
/// `completed`, `cancelled`), preserving exact English words for `Language::En`.
pub(crate) fn localize_todo_status(canonical_status: &str, lang: Language) -> &str {
    use Language as L;
    match (lang, canonical_status) {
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
    let status_word = localize_todo_status(canonical_status, lang);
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

/// Localized description of a [`crate::settings::SettingKind`], preserving exact
/// English strings for `Language::En`.
pub(crate) fn format_setting_kind(lang: Language, kind: crate::settings::SettingKind) -> String {
    use crate::settings::SettingKind;
    use Language as L;
    match (lang, kind) {
        (L::En, other) => other.label(),
        (L::Ko, SettingKind::Bool) => "참/거짓(boolean)".to_string(),
        (L::Ko, SettingKind::Text) => "문자열".to_string(),
        (L::Ko, SettingKind::Enum(values)) => format!("다음 중 하나: {}", values.join(", ")),
        (L::Ko, SettingKind::Number) => "숫자".to_string(),
        (L::Ko, SettingKind::Array) => "문자열 목록".to_string(),
        (L::Jp, SettingKind::Bool) => "真偽値(boolean)".to_string(),
        (L::Jp, SettingKind::Text) => "文字列".to_string(),
        (L::Jp, SettingKind::Enum(values)) => format!("次のいずれか: {}", values.join(", ")),
        (L::Jp, SettingKind::Number) => "数値".to_string(),
        (L::Jp, SettingKind::Array) => "文字列の配列".to_string(),
        (L::Zh, SettingKind::Bool) => "布尔值(boolean)".to_string(),
        (L::Zh, SettingKind::Text) => "字符串".to_string(),
        (L::Zh, SettingKind::Enum(values)) => format!("以下之一: {}", values.join(", ")),
        (L::Zh, SettingKind::Number) => "数字".to_string(),
        (L::Zh, SettingKind::Array) => "字符串列表".to_string(),
        (L::Es, SettingKind::Bool) => "un booleano".to_string(),
        (L::Es, SettingKind::Text) => "una cadena".to_string(),
        (L::Es, SettingKind::Enum(values)) => format!("uno de {}", values.join(", ")),
        (L::Es, SettingKind::Number) => "un número".to_string(),
        (L::Es, SettingKind::Array) => "una lista de cadenas".to_string(),
    }
}

/// Localized type-mismatch message for `/settings`, keeping English exact.
pub(crate) fn format_setting_type_error(lang: Language, spec: &crate::settings::SettingSpec) -> String {
    let label = super::setting_label(lang, spec.id, spec.ui.label);
    let kind = format_setting_kind(lang, spec.kind);
    match lang {
        Language::En => format!("{label} needs {kind}"),
        Language::Ko => format!("{label} 항목은 {kind} 값이 필요합니다"),
        Language::Jp => format!("{label} には {kind} が必要です"),
        Language::Zh => format!("{label} 需要{kind}"),
        Language::Es => format!("{label} requiere {kind}"),
    }
}

/// Localized editor validation error for `/settings`, keeping English exact.
pub(crate) fn format_setting_edit_error(lang: Language, spec: &crate::settings::SettingSpec) -> String {
    if !matches!(spec.kind, crate::settings::SettingKind::Number) {
        return format_setting_type_error(lang, spec);
    }
    let label = super::setting_label(lang, spec.id, spec.ui.label);
    match (lang, spec.range().map(|range| (*range.start(), *range.end()))) {
        (Language::En, None) => format!("{label} needs a whole number"),
        (Language::En, Some((min, i64::MAX))) => format!("{label} needs a whole number, {min} or more"),
        (Language::En, Some((min, max))) => format!("{label} needs a whole number from {min} to {max}"),
        (Language::Ko, None) => format!("{label} 항목은 정수가 필요합니다"),
        (Language::Ko, Some((min, i64::MAX))) => format!("{label} 항목은 {min} 이상의 정수가 필요합니다"),
        (Language::Ko, Some((min, max))) => format!("{label} 항목은 {min}∼{max} 범위의 정수가 필요합니다"),
        (Language::Jp, None) => format!("{label} には整数が必要です"),
        (Language::Jp, Some((min, i64::MAX))) => format!("{label} には {min} 以上の整数が必要です"),
        (Language::Jp, Some((min, max))) => format!("{label} には {min}〜{max} の整数が必要です"),
        (Language::Zh, None) => format!("{label} 需要整数"),
        (Language::Zh, Some((min, i64::MAX))) => format!("{label} 需要不小于 {min} 的整数"),
        (Language::Zh, Some((min, max))) => format!("{label} 需要 {min} 到 {max} 之间的整数"),
        (Language::Es, None) => format!("{label} requiere un número entero"),
        (Language::Es, Some((min, i64::MAX))) => format!("{label} requiere un entero de {min} o más"),
        (Language::Es, Some((min, max))) => format!("{label} requiere un entero entre {min} y {max}"),
    }
}

/// Localize daemon-owned setting placeholder strings for display, leaving
/// real values and English untouched.
pub(crate) fn format_daemon_placeholder(lang: Language, raw: &str) -> Option<&'static str> {
    use Language as L;
    match (lang, raw) {
        (L::En, _) => None,
        (L::Ko, "(invalid daemon value)") => Some("(잘못된 데몬 값)"),
        (L::Ko, "(not reported)") => Some("(보고되지 않음)"),
        (L::Jp, "(invalid daemon value)") => Some("(無効なデーモン値)"),
        (L::Jp, "(not reported)") => Some("(未報告)"),
        (L::Zh, "(invalid daemon value)") => Some("(无效的守护进程值)"),
        (L::Zh, "(not reported)") => Some("(未报告)"),
        (L::Es, "(invalid daemon value)") => Some("(valor de daemon no válido)"),
        (L::Es, "(not reported)") => Some("(no informado)"),
        _ => None,
    }
}

/// Localize standard daemon-settings status/error sentences while preserving
/// English and custom server error text verbatim.
pub(crate) fn localize_daemon_reason<'a>(lang: Language, raw: &'a str) -> std::borrow::Cow<'a, str> {
    use Language as L;
    let mapped = match (lang, raw) {
        (L::En, _) => None,
        (L::Ko, "the connection is closed") => Some("연결이 닫혀 있습니다"),
        (L::Jp, "the connection is closed") => Some("接続が閉じられています"),
        (L::Zh, "the connection is closed") => Some("连接已关闭"),
        (L::Es, "the connection is closed") => Some("la conexión está cerrada"),
        (L::Ko, "the bridge does not report daemon settings") => Some("이 브리지는 데몬 설정 보고를 지원하지 않습니다"),
        (L::Jp, "the bridge does not report daemon settings") => {
            Some("このブリッジはデーモン設定の報告に対応していません")
        }
        (L::Zh, "the bridge does not report daemon settings") => Some("此桥接器不支持上报守护进程设置"),
        (L::Es, "the bridge does not report daemon settings") => {
            Some("el puente no informa la configuración del daemon")
        }
        (L::Ko, "the daemon does not report daemon settings") => Some("이 데몬은 설정 보고를 지원하지 않습니다"),
        (L::Jp, "the daemon does not report daemon settings") => Some("このデーモンは設定の報告に対応していません"),
        (L::Zh, "the daemon does not report daemon settings") => Some("此守护进程不支持上报设置"),
        (L::Es, "the daemon does not report daemon settings") => Some("el daemon no informa su configuración"),
        (L::Ko, "Not connected to the daemon; no setting was saved.") => {
            Some("데몬에 연결되어 있지 않아 설정을 저장하지 않았습니다.")
        }
        (L::Jp, "Not connected to the daemon; no setting was saved.") => {
            Some("デーモンに接続されていないため設定は保存されませんでした。")
        }
        (L::Zh, "Not connected to the daemon; no setting was saved.") => Some("未连接到守护进程；未保存设置。"),
        (L::Es, "Not connected to the daemon; no setting was saved.") => {
            Some("No está conectado al daemon; no se guardó ninguna configuración.")
        }
        _ => None,
    };
    match mapped {
        Some(text) => std::borrow::Cow::Borrowed(text),
        None => std::borrow::Cow::Borrowed(raw),
    }
}

/// Localize `/swarm` picker row label, state detail, and preview field labels
/// while keeping `Language::En` identical.
pub(crate) fn localize_swarm_row(lang: Language, row: &crate::sdk_bridge::SwarmRow) -> (String, String, Vec<String>) {
    use Language as L;
    if lang == L::En {
        return (row.label.clone(), row.detail.clone(), row.preview.clone());
    }

    let label = if row.parent {
        if let Some(rest) = row.label.strip_prefix("parent: ") {
            let prefix = match lang {
                L::Ko => "상위: ",
                L::Jp => "親: ",
                L::Zh => "父会话: ",
                L::Es => "padre: ",
                L::En => "parent: ",
            };
            format!("{prefix}{rest}")
        } else {
            row.label.clone()
        }
    } else {
        row.label.clone()
    };

    let detail = localize_swarm_state_value(lang, &row.detail).into_owned();
    let preview = row
        .preview
        .iter()
        .map(|line| localize_swarm_preview_line(lang, line))
        .collect();
    (label, detail, preview)
}

fn localize_swarm_state_value<'a>(lang: Language, raw: &'a str) -> std::borrow::Cow<'a, str> {
    use Language as L;
    let mapped = match (lang, raw) {
        (L::Ko, "(state not reported)") => Some("(상태 미보고)"),
        (L::Ko, "not listed") => Some("목록에 없음"),
        (L::Ko, "not listed in this session list") => Some("이 세션 목록에 없음"),
        (L::Ko, "spawned") => Some("생성됨"),
        (L::Ko, "running") => Some("실행 중"),
        (L::Ko, "running_stale") => Some("응답 지연"),
        (L::Ko, "queued") => Some("대기열"),
        (L::Ko, "blocked") => Some("차단됨"),
        (L::Ko, "pending") => Some("대기 중"),
        (L::Ko, "todo") => Some("예정"),
        (L::Ko, "streaming") => Some("출력 중"),
        (L::Ko, "thinking") => Some("생각 중"),
        (L::Ko, "ready") => Some("준비됨"),
        (L::Ko, "completed") => Some("완료됨"),
        (L::Ko, "done") => Some("완료"),
        (L::Ko, "failed") => Some("실패"),
        (L::Ko, "stopped") => Some("중지됨"),
        (L::Ko, "crashed") => Some("비정상 종료"),
        (L::Jp, "(state not reported)") => Some("(状態未報告)"),
        (L::Jp, "not listed") => Some("一覧になし"),
        (L::Jp, "not listed in this session list") => Some("このセッション一覧にありません"),
        (L::Jp, "spawned") => Some("起動済み"),
        (L::Jp, "running") => Some("実行中"),
        (L::Jp, "running_stale") => Some("応答停滞"),
        (L::Jp, "queued") => Some("待機列"),
        (L::Jp, "blocked") => Some("ブロック中"),
        (L::Jp, "pending") => Some("保留中"),
        (L::Jp, "todo") => Some("未着手"),
        (L::Jp, "streaming") => Some("出力中"),
        (L::Jp, "thinking") => Some("思考中"),
        (L::Jp, "ready") => Some("準備完了"),
        (L::Jp, "completed") => Some("完了"),
        (L::Jp, "done") => Some("完了"),
        (L::Jp, "failed") => Some("失敗"),
        (L::Jp, "stopped") => Some("停止"),
        (L::Jp, "crashed") => Some("異常終了"),
        (L::Zh, "(state not reported)") => Some("(未报告状态)"),
        (L::Zh, "not listed") => Some("未列出"),
        (L::Zh, "not listed in this session list") => Some("未在此会话列表中"),
        (L::Zh, "spawned") => Some("已启动"),
        (L::Zh, "running") => Some("运行中"),
        (L::Zh, "running_stale") => Some("响应停滞"),
        (L::Zh, "queued") => Some("排队中"),
        (L::Zh, "blocked") => Some("已阻塞"),
        (L::Zh, "pending") => Some("等待中"),
        (L::Zh, "todo") => Some("待办"),
        (L::Zh, "streaming") => Some("输出中"),
        (L::Zh, "thinking") => Some("思考中"),
        (L::Zh, "ready") => Some("就绪"),
        (L::Zh, "completed") => Some("已完成"),
        (L::Zh, "done") => Some("完成"),
        (L::Zh, "failed") => Some("失败"),
        (L::Zh, "stopped") => Some("已停止"),
        (L::Zh, "crashed") => Some("异常退出"),
        (L::Es, "(state not reported)") => Some("(estado no informado)"),
        (L::Es, "not listed") => Some("no listado"),
        (L::Es, "not listed in this session list") => Some("no aparece en esta lista de sesiones"),
        (L::Es, "spawned") => Some("iniciado"),
        (L::Es, "running") => Some("en ejecución"),
        (L::Es, "running_stale") => Some("sin respuesta"),
        (L::Es, "queued") => Some("en cola"),
        (L::Es, "blocked") => Some("bloqueado"),
        (L::Es, "pending") => Some("pendiente"),
        (L::Es, "todo") => Some("por hacer"),
        (L::Es, "streaming") => Some("transmitiendo"),
        (L::Es, "thinking") => Some("pensando"),
        (L::Es, "ready") => Some("listo"),
        (L::Es, "completed") => Some("completado"),
        (L::Es, "done") => Some("hecho"),
        (L::Es, "failed") => Some("fallido"),
        (L::Es, "stopped") => Some("detenido"),
        (L::Es, "crashed") => Some("colgado"),
        _ => None,
    };
    match mapped {
        Some(text) => std::borrow::Cow::Borrowed(text),
        None => std::borrow::Cow::Borrowed(raw),
    }
}

fn localize_no_directory(lang: Language, raw: &str) -> &str {
    use Language as L;
    match (lang, raw) {
        (L::Ko, "(no directory)") => "(디렉터리 없음)",
        (L::Jp, "(no directory)") => "(ディレクトリなし)",
        (L::Zh, "(no directory)") => "(无目录)",
        (L::Es, "(no directory)") => "(sin directorio)",
        _ => raw,
    }
}

fn localize_session_status<'a>(lang: Language, raw: &'a str) -> std::borrow::Cow<'a, str> {
    use Language as L;
    let mapped = match (lang, raw) {
        (L::Ko, "attached") => Some("연결됨"),
        (L::Ko, "detached") => Some("연결 해제됨"),
        (L::Ko, "idle") => Some("대기"),
        (L::Ko, "active") => Some("활성"),
        (L::Ko, "closed") => Some("닫힘"),
        (L::Ko, "archived") => Some("보관됨"),
        (L::Jp, "attached") => Some("接続中"),
        (L::Jp, "detached") => Some("切断済み"),
        (L::Jp, "idle") => Some("待機中"),
        (L::Jp, "active") => Some("アクティブ"),
        (L::Jp, "closed") => Some("終了"),
        (L::Jp, "archived") => Some("アーカイブ済み"),
        (L::Zh, "attached") => Some("已连接"),
        (L::Zh, "detached") => Some("已断开"),
        (L::Zh, "idle") => Some("空闲"),
        (L::Zh, "active") => Some("活跃"),
        (L::Zh, "closed") => Some("已关闭"),
        (L::Zh, "archived") => Some("已归档"),
        (L::Es, "attached") => Some("conectada"),
        (L::Es, "detached") => Some("desconectada"),
        (L::Es, "idle") => Some("inactiva"),
        (L::Es, "active") => Some("activa"),
        (L::Es, "closed") => Some("cerrada"),
        (L::Es, "archived") => Some("archivada"),
        _ => None,
    };
    match mapped {
        Some(text) => std::borrow::Cow::Borrowed(text),
        None => localize_swarm_state_value(lang, raw),
    }
}

fn localize_swarm_preview_line(lang: Language, line: &str) -> String {
    use Language as L;
    if let Some(rest) = line.strip_prefix("state: ") {
        let key = match lang {
            L::Ko => "상태",
            L::Jp => "状態",
            L::Zh => "状态",
            L::Es => "estado",
            L::En => "state",
        };
        return format!("{key}: {}", localize_swarm_state_value(lang, rest));
    }
    if let Some(rest) = line.strip_prefix("task: ") {
        let key = match lang {
            L::Ko => "작업",
            L::Jp => "タスク",
            L::Zh => "任务",
            L::Es => "tarea",
            L::En => "task",
        };
        return format!("{key}: {rest}");
    }
    if let Some(rest) = line.strip_prefix("reported: ") {
        let key = match lang {
            L::Ko => "보고",
            L::Jp => "報告",
            L::Zh => "报告",
            L::Es => "informado",
            L::En => "reported",
        };
        return format!("{key}: {rest}");
    }
    if let Some(rest) = line.strip_prefix("last active: ") {
        let key = match lang {
            L::Ko => "최근 활동",
            L::Jp => "最終アクティブ",
            L::Zh => "最近活跃",
            L::Es => "última actividad",
            L::En => "last active",
        };
        let value = format_daemon_placeholder(lang, rest).unwrap_or(rest);
        return format!("{key}: {value}");
    }
    if let Some(rest) = line.strip_prefix("directory: ") {
        let key = match lang {
            L::Ko => "디렉터리",
            L::Jp => "ディレクトリ",
            L::Zh => "目录",
            L::Es => "directorio",
            L::En => "directory",
        };
        let value = localize_no_directory(lang, rest);
        return format!("{key}: {value}");
    }
    if let Some(rest) = line.strip_prefix("session: ") {
        let key = match lang {
            L::Ko => "세션",
            L::Jp => "セッション",
            L::Zh => "会话",
            L::Es => "sesión",
            L::En => "session",
        };
        return format!("{key}: {rest}");
    }
    match (lang, line) {
        (L::Ko, "enter attaches to this child; /swarm there lists its own children") => {
            "enter로 이 하위 세션에 연결합니다. 연결 후 /swarm으로 그 하위 목록을 봅니다".to_string()
        }
        (L::Jp, "enter attaches to this child; /swarm there lists its own children") => {
            "enter でこの子セッションに接続します。接続先で /swarm を使うとさらに子一覧を表示します".to_string()
        }
        (L::Zh, "enter attaches to this child; /swarm there lists its own children") => {
            "按 enter 连接到此子会话；连接后执行 /swarm 可查看其子会话".to_string()
        }
        (L::Es, "enter attaches to this child; /swarm there lists its own children") => {
            "enter conecta a este hijo; /swarm allí lista sus propios hijos".to_string()
        }
        (L::Ko, "enter returns to the parent session") => "enter로 상위 세션으로 돌아갑니다".to_string(),
        (L::Jp, "enter returns to the parent session") => "enter で親セッションに戻ります".to_string(),
        (L::Zh, "enter returns to the parent session") => "按 enter 返回父会话".to_string(),
        (L::Es, "enter returns to the parent session") => "enter vuelve a la sesión padre".to_string(),
        (L::Ko, "enter still asks the harness to attach to it") => {
            "enter로 하네스에 이 세션 연결을 요청합니다".to_string()
        }
        (L::Jp, "enter still asks the harness to attach to it") => {
            "enter でハーネスにこのセッションへの接続を要求します".to_string()
        }
        (L::Zh, "enter still asks the harness to attach to it") => "按 enter 仍会请求 harness 连接到此会话".to_string(),
        (L::Es, "enter still asks the harness to attach to it") => {
            "enter igualmente pide al harness conectarse a ella".to_string()
        }
        _ => line.to_string(),
    }
}

/// Localize `/switch` and `/resume` session picker detail (session status),
/// header line (`{directory} · {detail}`), and preview speaker prefixes
/// (`you:`, `assistant:`) while keeping English exact.
pub(crate) fn localize_session_picker_parts(lang: Language, detail: &str, preview: &[String]) -> (String, Vec<String>) {
    use Language as L;
    if lang == L::En {
        return (detail.to_string(), preview.to_vec());
    }
    let detail = localize_session_status(lang, detail).into_owned();
    let preview = preview
        .iter()
        .enumerate()
        .map(|(index, line)| {
            if index == 0
                && let Some((dir, tail)) = line.rsplit_once(" · ")
            {
                let localized_dir = localize_no_directory(lang, dir);
                let localized_tail = localize_session_status(lang, tail);
                return format!("{localized_dir} · {localized_tail}");
            }
            if let Some(rest) = line.strip_prefix("you: ") {
                let prefix = match lang {
                    L::Ko => "나: ",
                    L::Jp => "あなた: ",
                    L::Zh => "你: ",
                    L::Es => "tú: ",
                    L::En => "you: ",
                };
                format!("{prefix}{rest}")
            } else if let Some(rest) = line.strip_prefix("assistant: ") {
                let prefix = match lang {
                    L::Ko => "어시스턴트: ",
                    L::Jp => "アシスタント: ",
                    L::Zh => "助手: ",
                    L::Es => "asistente: ",
                    L::En => "assistant: ",
                };
                format!("{prefix}{rest}")
            } else {
                line.clone()
            }
        })
        .collect();
    (detail, preview)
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
        assert_eq!(localize_todo_status("completed", Language::En), "completed");
        assert_eq!(localize_todo_status("completed", Language::Ko), "완료");
        assert_eq!(localize_todo_status("cancelled", Language::Ko), "취소됨");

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

    #[test]
    fn swarm_and_session_picker_preview_labels_preserve_english_and_localize_korean() {
        let child = crate::sdk_bridge::SwarmRow {
            id: "child-1".to_string(),
            label: "워커A".to_string(),
            detail: "(state not reported)".to_string(),
            task: Some("테스트 작업".to_string()),
            report: Some("완료 보고".to_string()),
            preview: vec![
                "state: (state not reported)".to_string(),
                "task: 테스트 작업".to_string(),
                "reported: 완료 보고".to_string(),
                "last active: (not reported)".to_string(),
                "directory: (no directory)".to_string(),
                "session: child-1".to_string(),
                "enter attaches to this child; /swarm there lists its own children".to_string(),
            ],
            parent: false,
        };
        let (en_label, en_detail, en_preview) = localize_swarm_row(Language::En, &child);
        assert_eq!(en_label, "워커A");
        assert_eq!(en_detail, "(state not reported)");
        assert_eq!(en_preview, child.preview);

        let (_ko_label, ko_detail, ko_preview) = localize_swarm_row(Language::Ko, &child);
        assert_eq!(ko_detail, "(상태 미보고)");
        assert_eq!(ko_preview[0], "상태: (상태 미보고)");
        assert_eq!(ko_preview[1], "작업: 테스트 작업");
        assert_eq!(ko_preview[2], "보고: 완료 보고");
        assert_eq!(ko_preview[3], "최근 활동: (보고되지 않음)");
        assert_eq!(ko_preview[4], "디렉터리: (디렉터리 없음)");
        assert_eq!(ko_preview[5], "세션: child-1");
        assert!(ko_preview[6].contains("하위 세션에 연결"), "{:?}", ko_preview[6]);

        let parent = crate::sdk_bridge::SwarmRow {
            id: "root-1".to_string(),
            label: "parent: 루트".to_string(),
            detail: "not listed".to_string(),
            task: None,
            report: None,
            preview: vec![
                "state: not listed in this session list".to_string(),
                "session: root-1".to_string(),
                "enter still asks the harness to attach to it".to_string(),
            ],
            parent: true,
        };
        let (ko_plabel, ko_pdetail, ko_ppreview) = localize_swarm_row(Language::Ko, &parent);
        assert_eq!(ko_plabel, "상위: 루트");
        assert_eq!(ko_pdetail, "목록에 없음");
        assert_eq!(ko_ppreview[0], "상태: 이 세션 목록에 없음");

        let (ko_sdetail, ko_spreview) = localize_session_picker_parts(
            Language::Ko,
            "attached",
            &[
                "(no directory) · attached".to_string(),
                "you: 안녕".to_string(),
                "assistant: 반갑습니다".to_string(),
            ],
        );
        assert_eq!(ko_sdetail, "연결됨");
        assert_eq!(ko_spreview[0], "(디렉터리 없음) · 연결됨");
        assert_eq!(ko_spreview[1], "나: 안녕");
        assert_eq!(ko_spreview[2], "어시스턴트: 반갑습니다");

        // Real daemon swarm lifecycle states localize cleanly while English and unknown states stay exact.
        let mut live_child = child.clone();
        live_child.detail = "completed".to_string();
        live_child.preview[0] = "state: running".to_string();
        let (_, ko_live_detail, ko_live_preview) = localize_swarm_row(Language::Ko, &live_child);
        assert_eq!(ko_live_detail, "완료됨");
        assert_eq!(ko_live_preview[0], "상태: 실행 중");
        let (_, en_live_detail, en_live_preview) = localize_swarm_row(Language::En, &live_child);
        assert_eq!(en_live_detail, "completed");
        assert_eq!(en_live_preview[0], "state: running");
    }
}
