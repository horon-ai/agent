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
