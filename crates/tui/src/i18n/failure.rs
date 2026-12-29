//! Why a turn failed, in the reader's language and with what to do next.
//!
//! The daemon writes these sentences in English and other code keys on their
//! words, so they are read here rather than changed there. What the server
//! itself said stays as it is: it is what a person searches for.

use horon_agent_tool_types::Language;
use std::borrow::Cow;

#[derive(Clone, Copy)]
enum Kind {
    Key,
    RateLimit,
    Server,
    Refused,
    Transport,
    Cut,
    Timeout,
    Empty,
    Guardrail,
    DiskFull,
}

/// What a line offers after the failure.
#[derive(Clone, Copy)]
enum Next {
    CheckKey,
    Retry,
    /// The turn counts as finished, so there is nothing to run on from.
    SendAgain,
    FreeSpace,
}

/// `message` as `lang` says it, with the next step on a line of its own.
/// A failure this does not know, such as a custom one, stays as it is.
pub fn turn_failure(lang: Language, message: &str) -> Cow<'_, str> {
    let Some((kind, status, detail)) = read(message) else {
        return Cow::Borrowed(message);
    };
    let mut shown = match lang {
        Language::En => message.to_string(),
        _ => {
            let mut shown = said(lang, kind).to_string();
            if let Some(status) = status {
                shown.push_str(&format!(" (HTTP {status})"));
            }
            // What the server said comes before where it was asked.
            match detail
                .split_once(": ")
                .filter(|(address, _)| !address.contains(' ') && address.contains("://"))
            {
                Some((address, reason)) => shown.push_str(&format!(": {reason} ({address})")),
                None if detail.is_empty() => {}
                None => shown.push_str(&format!(": {detail}")),
            }
            shown
        }
    };
    if let Some(next) = next(kind, message) {
        shown.push('\n');
        shown.push_str(offer(lang, next));
    }
    Cow::Owned(shown)
}

/// The kind of failure, the HTTP status and what the server said.
fn read(message: &str) -> Option<(Kind, Option<&str>, &str)> {
    if message.starts_with("The model ended its turn without any visible output") {
        return Some((Kind::Empty, None, ""));
    }
    if message.starts_with("Provider guardrail stopped the response") {
        return Some((Kind::Guardrail, None, ""));
    }
    if message.starts_with("Provider stream timed out") || message.starts_with("Provider stream idle timeout") {
        return Some((Kind::Timeout, None, ""));
    }
    let after = |marker: &str| {
        message
            .split_once(marker)
            // The marker follows the name of the interface and nothing else.
            .filter(|(label, _)| !label.contains(':'))
            .map(|(_, rest)| rest)
    };
    for (marker, kind) in [
        (" provider authentication failed (HTTP ", Kind::Key),
        (" provider rate limit exceeded (HTTP ", Kind::RateLimit),
        (" provider server error (HTTP ", Kind::Server),
        (" provider request failed (HTTP ", Kind::Refused),
    ] {
        if let Some((status, rest)) = after(marker).and_then(|rest| rest.split_once(") at ")) {
            return Some((kind, Some(status), rest));
        }
    }
    if let Some(rest) = after(" provider transport error at ") {
        return Some((Kind::Transport, None, rest));
    }
    if after(" stream ended before the response finished").is_some() {
        return Some((Kind::Cut, None, ""));
    }
    if let Some(rest) = after(" stream returned an error: ") {
        return Some((Kind::Server, None, rest));
    }
    if let Some(rest) = after(" stream error: ") {
        return Some((Kind::Cut, None, rest));
    }
    // 28 is what Linux and macOS call a full disk; 112 (and the explicit
    // handle-full message for 39) is Windows. Match both bare and wrapped
    // `StoreError::Io` chains (e.g. `save_ahead`, `resume_commit`, restore).
    if (message.starts_with("store error [internal:io]") || message.contains(": store error [internal:io]"))
        && ["(os error 28)", "(os error 112)", "The disk is full. (os error 39)"]
            .iter()
            .any(|code| message.contains(code))
    {
        return Some((Kind::DiskFull, None, ""));
    }
    None
}

fn is_limit_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("context limit") || lower.contains("token limit") || lower.contains("plan limit")
}

fn next(kind: Kind, message: &str) -> Option<Next> {
    match kind {
        Kind::Key => Some(Next::CheckKey),
        Kind::RateLimit | Kind::Server if is_limit_message(message) => None,
        Kind::RateLimit | Kind::Server | Kind::Transport | Kind::Cut | Kind::Timeout => Some(Next::Retry),
        Kind::Empty => Some(Next::SendAgain),
        Kind::DiskFull => Some(Next::FreeSpace),
        Kind::Refused | Kind::Guardrail => None,
    }
}

fn said(lang: Language, kind: Kind) -> &'static str {
    use Kind as K;
    match lang {
        Language::En => "",
        Language::Ko => match kind {
            K::Key => "모델 서버가 API 키를 받아들이지 않았습니다",
            K::RateLimit => "모델 서버의 사용 한도에 걸렸습니다",
            K::Server => "모델 서버에 오류가 났습니다",
            K::Refused => "모델 서버가 요청을 거절했습니다",
            K::Transport => "모델 서버에 연결하지 못했습니다",
            K::Cut => "모델 서버의 답이 중간에 끊겼습니다",
            K::Timeout => "모델 서버 응답이 시간 초과되었습니다",
            K::DiskFull => "Horon의 데이터를 두는 디스크가 꽉 차서 대화를 저장하지 못했습니다",
            K::Empty => "모델이 빈 답을 보냈습니다",
            K::Guardrail => "모델 제공자의 안전 장치가 답을 막았습니다. 요청을 다르게 쓰거나 맥락을 더 알려 주세요",
        },
        Language::Jp => match kind {
            K::Key => "モデルサーバーが API キーを受け付けませんでした",
            K::RateLimit => "モデルサーバーの利用上限に達しました",
            K::Server => "モデルサーバーでエラーが発生しました",
            K::Refused => "モデルサーバーがリクエストを拒否しました",
            K::Transport => "モデルサーバーに接続できませんでした",
            K::Cut => "モデルサーバーの応答が途中で切れました",
            K::Timeout => "モデルサーバーの応答がタイムアウトしました",
            K::DiskFull => "Horon のデータを置くディスクがいっぱいで、会話を保存できませんでした",
            K::Empty => "モデルが空の応答を返しました",
            K::Guardrail => {
                "モデル提供元の安全機構が応答を止めました。依頼を言い換えるか、背景をもう少し伝えてください"
            }
        },
        Language::Zh => match kind {
            K::Key => "模型服务器不接受该 API 密钥",
            K::RateLimit => "已达到模型服务器的使用上限",
            K::Server => "模型服务器出错",
            K::Refused => "模型服务器拒绝了请求",
            K::Transport => "无法连接到模型服务器",
            K::Cut => "模型服务器的回答中途断开",
            K::Timeout => "等待模型服务器响应超时",
            K::DiskFull => "存放 Horon 数据的磁盘已满，无法保存对话",
            K::Empty => "模型返回了空回答",
            K::Guardrail => "模型提供方的安全机制拦截了回答。请换一种说法或补充更多背景",
        },
        Language::Es => match kind {
            K::Key => "El servidor del modelo no aceptó la clave de API",
            K::RateLimit => "Se alcanzó el límite de uso del servidor del modelo",
            K::Server => "El servidor del modelo tuvo un error",
            K::Refused => "El servidor del modelo rechazó la solicitud",
            K::Transport => "No se pudo conectar con el servidor del modelo",
            K::Cut => "La respuesta del servidor del modelo se cortó",
            K::Timeout => "Se agotó el tiempo de espera de la respuesta del servidor del modelo",
            K::DiskFull => "El disco donde Horon guarda sus datos está lleno y no se pudo guardar la conversación",
            K::Empty => "El modelo devolvió una respuesta vacía",
            K::Guardrail => "La protección del proveedor detuvo la respuesta. Reformule la solicitud o dé más contexto",
        },
    }
}

fn offer(lang: Language, next: Next) -> &'static str {
    match (lang, next) {
        (Language::En, Next::CheckKey) => "Check the API key of this provider.",
        (Language::En, Next::Retry) => "/retry runs this turn on from here.",
        (Language::En, Next::SendAgain) => "Sending the message again may help.",
        (Language::En, Next::FreeSpace) => {
            "The disk with Horon's data is full. Free some space and send the message again; the saved conversation is unchanged."
        }
        (Language::Ko, Next::CheckKey) => "이 제공자의 API 키를 확인하세요.",
        (Language::Ko, Next::Retry) => "/retry로 이 턴을 이어서 실행할 수 있습니다.",
        (Language::Ko, Next::SendAgain) => "메시지를 다시 보내 보세요.",
        (Language::Ko, Next::FreeSpace) => "공간을 비운 뒤 메시지를 다시 보내세요. 저장된 대화는 그대로 있습니다.",
        (Language::Jp, Next::CheckKey) => "このプロバイダーの API キーを確認してください。",
        (Language::Jp, Next::Retry) => "/retry でこのターンを続けて実行できます。",
        (Language::Jp, Next::SendAgain) => "メッセージをもう一度送ってみてください。",
        (Language::Jp, Next::FreeSpace) => {
            "空きを作ってから、メッセージをもう一度送ってください。保存済みの会話はそのままです。"
        }
        (Language::Zh, Next::CheckKey) => "请检查该提供方的 API 密钥。",
        (Language::Zh, Next::Retry) => "用 /retry 可以接着执行这一轮次。",
        (Language::Zh, Next::SendAgain) => "请尝试再次发送消息。",
        (Language::Zh, Next::FreeSpace) => "请腾出空间后再次发送消息。已保存的对话没有变化。",
        (Language::Es, Next::CheckKey) => "Compruebe la clave de API de este proveedor.",
        (Language::Es, Next::Retry) => "/retry continúa este turno desde aquí.",
        (Language::Es, Next::SendAgain) => "Pruebe a enviar el mensaje de nuevo.",
        (Language::Es, Next::FreeSpace) => {
            "Libere espacio y envíe el mensaje de nuevo. La conversación guardada sigue igual."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_turn_says_why_in_the_readers_language_and_what_to_do() {
        let refused = "OpenAI-compatible provider authentication failed (HTTP 401) at https://a.b/v1: no such key";
        assert_eq!(
            turn_failure(Language::Ko, refused),
            "모델 서버가 API 키를 받아들이지 않았습니다 (HTTP 401): no such key (https://a.b/v1)\n이 제공자의 API 키를 확인하세요."
        );
        assert_eq!(
            turn_failure(Language::En, refused),
            format!("{refused}\nCheck the API key of this provider.")
        );
        let cut = "Anthropic stream error: connection reset";
        assert_eq!(
            turn_failure(Language::Ko, cut),
            "모델 서버의 답이 중간에 끊겼습니다: connection reset\n/retry로 이 턴을 이어서 실행할 수 있습니다."
        );
        for full in [
            "store error [internal:io] io error: No space left on device (os error 28)",
            "store error [internal:io] io error: There is not enough space on the disk. (os error 112)",
            "an earlier commit of this session is not durable: store error [internal:io] io error: No space left on device (os error 28)",
            "resumed session s1 is not durable yet; retry: store error [internal:io] io error: No space left on device (os error 28)",
        ] {
            let shown = turn_failure(Language::Ko, full);
            assert!(
                shown.contains("디스크가 꽉 차서") && !shown.contains("os error") && !shown.contains("/retry"),
                "{shown}"
            );
            assert!(turn_failure(Language::En, full).contains("Free some space"), "{full}");
        }
        let not_disk_full = "store error [internal:io] io error: Directory not empty (os error 39)";
        assert_eq!(turn_failure(Language::Ko, not_disk_full), not_disk_full);
        let eof = "OpenAI Responses stream ended before the response finished (no response.completed event)";
        assert_eq!(
            turn_failure(Language::Ko, eof),
            "모델 서버의 답이 중간에 끊겼습니다\n/retry로 이 턴을 이어서 실행할 수 있습니다."
        );
        let sse_err = "Anthropic-compatible stream returned an error: overloaded_error";
        assert_eq!(
            turn_failure(Language::Ko, sse_err),
            "모델 서버에 오류가 났습니다: overloaded_error\n/retry로 이 턴을 이어서 실행할 수 있습니다."
        );
        let timeout = "Provider stream idle timeout waiting for the next meaningful event";
        assert_eq!(
            turn_failure(Language::Ko, timeout),
            "모델 서버 응답이 시간 초과되었습니다\n/retry로 이 턴을 이어서 실행할 수 있습니다."
        );
        let limit = "OpenAI-compatible provider rate limit exceeded (HTTP 429) at https://a.b/v1: plan limit reached";
        assert_eq!(
            turn_failure(Language::Ko, limit),
            "모델 서버의 사용 한도에 걸렸습니다 (HTTP 429): plan limit reached (https://a.b/v1)"
        );
        let reqwest_url = "OpenAI stream error: error decoding response body for url (https://a.b/v1): unexpected EOF";
        assert_eq!(
            turn_failure(Language::Ko, reqwest_url),
            "모델 서버의 답이 중간에 끊겼습니다: error decoding response body for url (https://a.b/v1): unexpected EOF\n/retry로 이 턴을 이어서 실행할 수 있습니다."
        );
    }

    #[test]
    fn a_failure_nobody_translated_stays_as_it_is() {
        for message in ["disk full", "hook: x provider server error (HTTP 500) at y: z", ""] {
            assert_eq!(turn_failure(Language::Ko, message), message);
        }
    }
}
