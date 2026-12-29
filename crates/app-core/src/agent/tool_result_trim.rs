//! An explicit, bounded trim of old tool results in the provider projection.
//!
//! The trim changes only what one request carries. The stored transcript, every
//! message id, and the pairing between each tool call and its result stay as
//! they are, so `history://current` still serves the original records. A
//! trimmed result keeps its call id, error flag and verdict; only its text is
//! replaced by the first part of the original and a note saying how much was
//! left out. Recent messages and error results are never trimmed.
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use crate::i18n::in_language;
use horon_agent_message_types::{ContentBlock, Message};
use horon_agent_tool_types::Language;

/// Smallest accepted size limit: below this a trim would keep too little to be useful.
pub const MIN_MAX_CHARS: usize = 200;
/// Largest accepted size limit.
pub const MAX_MAX_CHARS: usize = 1_000_000;
/// Limit used when the user gives none.
pub const DEFAULT_MAX_CHARS: usize = 4_000;
/// The newest messages are never trimmed: the model is still working with them.
pub const KEEP_RECENT_MESSAGES: usize = 6;
/// How much of a trimmed result is kept at its start.
const HEAD_CHARS: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrimPolicy {
    pub max_chars: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct TrimStats {
    pub results: usize,
    pub chars_removed: usize,
}

impl TrimPolicy {
    /// Validate a user-supplied limit. A refused limit changes nothing.
    pub fn new(max_chars: usize) -> anyhow::Result<Self> {
        if !(MIN_MAX_CHARS..=MAX_MAX_CHARS).contains(&max_chars) {
            anyhow::bail!(
                "The trim limit must be between {MIN_MAX_CHARS} and {MAX_MAX_CHARS} characters, not {max_chars}."
            );
        }
        Ok(Self { max_chars })
    }
}

#[inline]
fn char_len(content: &str) -> usize {
    if content.is_ascii() {
        content.len()
    } else {
        content.chars().count()
    }
}

#[inline]
fn head_end_for_trim(content: &str) -> usize {
    if content.is_ascii() {
        return HEAD_CHARS.min(content.len());
    }
    content
        .char_indices()
        .nth(HEAD_CHARS)
        .map_or(content.len(), |(idx, _)| idx)
}

fn push_usize(out: &mut String, mut value: usize) {
    let mut buf = [0u8; 20];
    let mut pos = buf.len();
    loop {
        pos -= 1;
        buf[pos] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    if let Ok(digits) = std::str::from_utf8(&buf[pos..]) {
        out.push_str(digits);
    }
}

/// What a trim would do to `messages`, without changing anything.
pub fn preview(messages: &[Message], policy: TrimPolicy) -> TrimStats {
    let mut stats = TrimStats::default();
    let protected_from = messages.len().saturating_sub(KEEP_RECENT_MESSAGES);
    for message in &messages[..protected_from] {
        for block in &message.content {
            if let ContentBlock::ToolResult { content, is_error, .. } = block
                && *is_error != Some(true)
                && content.len() > policy.max_chars
            {
                let total = char_len(content);
                if total > policy.max_chars {
                    stats.results += 1;
                    stats.chars_removed += total.saturating_sub(HEAD_CHARS);
                }
            }
        }
    }
    stats
}

/// A copy of `messages` with the eligible tool results shortened.
///
/// Returns `None` when nothing is eligible, so an unaffected request keeps
/// borrowing its snapshot.
pub fn apply(messages: &[Message], policy: TrimPolicy) -> Option<Vec<Message>> {
    let protected_from = messages.len().saturating_sub(KEEP_RECENT_MESSAGES);
    let mut trimmed: Option<Vec<Message>> = None;
    for (msg_idx, message) in messages[..protected_from].iter().enumerate() {
        for (block_idx, block) in message.content.iter().enumerate() {
            let ContentBlock::ToolResult { content, is_error, .. } = block else {
                continue;
            };
            if *is_error == Some(true) || content.len() <= policy.max_chars {
                continue;
            }
            let total = char_len(content);
            if total <= policy.max_chars {
                continue;
            }
            let head_end = head_end_for_trim(content);
            let out = trimmed.get_or_insert_with(|| messages.to_vec());
            if let Some(ContentBlock::ToolResult { content: dst, .. }) = out[msg_idx].content.get_mut(block_idx) {
                let head = &content[..head_end];
                let removed = total.saturating_sub(HEAD_CHARS);
                let mut replacement = String::with_capacity(head.len() + 132);
                replacement.push_str(head);
                replacement.push_str("\n[");
                push_usize(&mut replacement, removed);
                replacement.push_str(
                    " characters trimmed from this request. The full result is stored in the session history (history://current).]",
                );
                *dst = replacement;
            }
        }
    }
    trimmed
}

static POLICIES: OnceLock<Mutex<HashMap<String, TrimPolicy>>> = OnceLock::new();

fn policies() -> std::sync::MutexGuard<'static, HashMap<String, TrimPolicy>> {
    POLICIES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The trim applied to this session's requests, if the user turned one on.
pub fn policy_for(session_id: &str) -> Option<TrimPolicy> {
    policies().get(session_id).copied()
}

pub fn set_policy(session_id: &str, policy: TrimPolicy) {
    policies().insert(session_id.to_owned(), policy);
}

/// Synchronize the live trim policy with `session.trim_chars`, clearing any
/// stale or out-of-range setting.
pub(crate) fn adopt(session: &mut crate::session::Session) {
    match session.trim_chars.map(TrimPolicy::new) {
        Some(Ok(policy)) => set_policy(&session.id, policy),
        _ => {
            session.trim_chars = None;
            clear_policy(&session.id);
        }
    }
}

/// Turn the trim off. Returns whether one was on.
pub fn clear_policy(session_id: &str) -> bool {
    policies().remove(session_id).is_some()
}

impl crate::agent::Agent {
    /// `/trim [status|preview|apply|off] [max_chars]`.
    ///
    /// `preview` and `status` change nothing. `apply` turns the trim on for this
    /// session's later requests and is refused, with the previous setting kept,
    /// when the limit is out of range. The stored transcript is never touched.
    pub(crate) fn trim_command(&mut self, args: &[String]) -> anyhow::Result<(serde_json::Value, String)> {
        use anyhow::bail;
        let session_id = self.session_id().to_owned();
        let lang = crate::i18n::effective_language_for_session(&session_id);
        let action = args.first().map(|arg| arg.trim().to_ascii_lowercase());
        let limit = match args.get(1) {
            Some(value) => Some(value.trim().parse::<usize>().map_err(|_| {
                anyhow::anyhow!(in_language!(
                    lang,
                    "The trim limit must be a whole number of characters, not '{value}'.",
                    "트리밍 한도는 글자 수를 나타내는 자연수여야 합니다 ('{value}' 불가).",
                    "トリムの上限は文字数を表す整数である必要があります ('{value}' は不可)。",
                    "裁剪上限必须是表示字符数的整数，不能是“{value}”。",
                    "El límite de recorte debe ser un número entero de caracteres, no '{value}'.",
                ))
            })?),
            None => None,
        };
        if args.len() > 2 {
            bail!(in_language!(
                lang,
                "Usage: /trim [status|preview|apply|off] [max_chars]",
                "사용법: /trim [status|preview|apply|off] [최대_글자수]",
                "使い方: /trim [status|preview|apply|off] [max_chars]",
                "用法：/trim [status|preview|apply|off] [最大字符数]",
                "Uso: /trim [status|preview|apply|off] [max_chars]",
            ));
        }
        let current = policy_for(&session_id);
        let choose = |limit: Option<usize>| -> anyhow::Result<TrimPolicy> {
            let max_chars = limit
                .or(current.map(|policy| policy.max_chars))
                .unwrap_or(DEFAULT_MAX_CHARS);
            TrimPolicy::new(max_chars).map_err(|_| {
                anyhow::anyhow!(in_language!(
                    lang,
                    "The trim limit must be between {MIN_MAX_CHARS} and {MAX_MAX_CHARS} characters, not {max_chars}.",
                    "트리밍 한도는 {MIN_MAX_CHARS}∼{MAX_MAX_CHARS}자 사이여야 합니다 ({max_chars} 불가).",
                    "トリムの上限は {MIN_MAX_CHARS}〜{MAX_MAX_CHARS} 文字の範囲で指定してください ({max_chars} は不可)。",
                    "裁剪上限必须在 {MIN_MAX_CHARS} 到 {MAX_MAX_CHARS} 个字符之间，不能是 {max_chars}。",
                    "El límite de recorte debe estar entre {MIN_MAX_CHARS} y {MAX_MAX_CHARS} caracteres, no {max_chars}.",
                ))
            })
        };
        match action.as_deref() {
            None | Some("status") | Some("preview") => {
                let policy = choose(limit)?;
                let stats = preview(&self.provider_messages(), policy);
                Ok((
                    serde_json::json!({"active": current.map(|policy| policy.max_chars), "preview": {"max_chars": policy.max_chars, "results": stats.results, "chars_removed": stats.chars_removed}}),
                    status_text(lang, current, policy, &stats),
                ))
            }
            Some("apply") => {
                let policy = choose(limit)?;
                let previous = self.session.trim_chars;
                self.session.trim_chars = Some(policy.max_chars);
                if let Err(err) = self.save_session() {
                    self.session.trim_chars = previous;
                    return Err(err);
                }
                set_policy(&session_id, policy);
                let stats = preview(&self.provider_messages(), policy);
                Ok((
                    serde_json::json!({"active": policy.max_chars, "preview": {"max_chars": policy.max_chars, "results": stats.results, "chars_removed": stats.chars_removed}}),
                    applied_text(lang, policy),
                ))
            }
            Some("off") => {
                let previous = self.session.trim_chars;
                if previous.is_some() {
                    self.session.trim_chars = None;
                    if let Err(err) = self.save_session() {
                        self.session.trim_chars = previous;
                        return Err(err);
                    }
                }
                let was_on = clear_policy(&session_id);
                Ok((serde_json::json!({"active": null}), off_text(lang, was_on)))
            }
            Some(other) => bail!(in_language!(
                lang,
                "Unknown /trim action '{other}'. Expected status, preview, apply, or off.",
                "알 수 없는 /trim 동작 '{other}'입니다. status, preview, apply, off 중 하나를 사용하세요.",
                "不明な /trim アクション '{other}' です。status, preview, apply, off のいずれかを指定してください。",
                "未知的 /trim 操作“{other}”。请使用 status、preview、apply 或 off。",
                "Acción de /trim desconocida '{other}'. Usa status, preview, apply u off.",
            )),
        }
    }
}

fn status_text(lang: Language, current: Option<TrimPolicy>, policy: TrimPolicy, stats: &TrimStats) -> String {
    let (removed, results, limit) = (stats.chars_removed, stats.results, policy.max_chars);
    match current.map(|active| active.max_chars) {
        Some(active) => in_language!(
            lang,
            "The trim is on at {active} characters. At {limit} characters the next requests carry {removed} fewer characters across {results} old tool result(s). Recent messages and error results are kept whole. Use `/trim off` to turn it off.",
            "트리밍이 {active}자 기준으로 켜져 있습니다. {limit}자 기준이면 오래된 도구 결과 {results}개에서 {removed}자가 다음 요청부터 빠집니다. 최근 메시지와 오류 결과는 그대로 둡니다. 끄려면 `/trim off`를 쓰세요.",
            "トリムは {active} 文字でオンです。{limit} 文字では、古いツール結果 {results} 件から {removed} 文字が次のリクエストから省かれます。最近のメッセージとエラー結果はそのままです。オフにするには `/trim off` を使います。",
            "裁剪已开启，上限为 {active} 个字符。以 {limit} 个字符计，后续请求会从 {results} 个旧工具结果中省去 {removed} 个字符。最近的消息和错误结果保持完整。使用 `/trim off` 关闭。",
            "El recorte está activo a partir de {active} caracteres. Con {limit} caracteres, las próximas solicitudes llevan {removed} caracteres menos en {results} resultado(s) antiguos. Los mensajes recientes y los errores se conservan enteros. Usa `/trim off` para desactivarlo.",
        ),
        None => in_language!(
            lang,
            "The trim is off. The next requests would carry {removed} fewer characters across {results} old tool result(s) over {limit} characters. Recent messages and error results are kept whole. Use `/trim apply` to turn it on.",
            "트리밍이 꺼져 있습니다. 켜면 {limit}자를 넘는 오래된 도구 결과 {results}개에서 {removed}자가 다음 요청부터 빠집니다. 최근 메시지와 오류 결과는 그대로 둡니다. 켜려면 `/trim apply`를 쓰세요.",
            "トリムはオフです。オンにすると、{limit} 文字を超える古いツール結果 {results} 件から {removed} 文字が次のリクエストから省かれます。最近のメッセージとエラー結果はそのままです。オンにするには `/trim apply` を使います。",
            "裁剪已关闭。开启后，后续请求会从 {results} 个超过 {limit} 个字符的旧工具结果中省去 {removed} 个字符。最近的消息和错误结果保持完整。使用 `/trim apply` 开启。",
            "El recorte está desactivado. Las próximas solicitudes llevarían {removed} caracteres menos en {results} resultado(s) antiguos de más de {limit} caracteres. Los mensajes recientes y los errores se conservan enteros. Usa `/trim apply` para activarlo.",
        ),
    }
}

fn applied_text(lang: Language, policy: TrimPolicy) -> String {
    let limit = policy.max_chars;
    in_language!(
        lang,
        "Trim on: tool results over {limit} characters are shortened in later requests. The stored history keeps the originals.",
        "트리밍을 켰습니다. {limit}자를 넘는 도구 결과를 다음 요청부터 줄여 보냅니다. 저장된 기록은 원본 그대로입니다.",
        "トリムをオンにしました。{limit} 文字を超えるツール結果は以後のリクエストで短くなります。保存された履歴は元のままです。",
        "已开启裁剪：后续请求会缩短超过 {limit} 个字符的工具结果。保存的历史保留原文。",
        "Recorte activado: los resultados de más de {limit} caracteres se acortan en las próximas solicitudes. El historial guardado conserva los originales.",
    )
}

fn off_text(lang: Language, was_on: bool) -> String {
    if was_on {
        in_language!(
            lang,
            "Trim off.",
            "트리밍을 껐습니다.",
            "トリムをオフにしました。",
            "已关闭裁剪。",
            "Recorte desactivado.",
        )
    } else {
        in_language!(
            lang,
            "The trim was already off.",
            "트리밍은 이미 꺼져 있습니다.",
            "トリムはすでにオフです。",
            "裁剪本来就是关闭的。",
            "El recorte ya estaba desactivado.",
        )
    }
}

#[cfg(test)]
#[path = "tool_result_trim_tests.rs"]
mod tests;
