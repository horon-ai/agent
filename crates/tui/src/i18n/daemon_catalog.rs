//! Names of the daemon's settings on the read-only `/settings` tab.
//!
//! The daemon reports a setting with an English name. The rows shared with the
//! Memory tab have their names in [`super::settings_catalog`]; the rest are
//! here. A key neither knows keeps the name the daemon sent.

use std::borrow::Cow;

use horon_agent_tool_types::Language;

use super::settings_catalog;

/// What the row `key` is called, given the `reported` name.
pub fn label<'a>(lang: Language, key: &str, reported: &'a str) -> Cow<'a, str> {
    let name = own(lang, key)
        // The client's own `language` and `timezone` are other settings.
        .or_else(|| key.contains('.').then(|| settings_catalog::lookup_label(lang, key)).flatten())
        .unwrap_or(reported);
    // The memory stores name their settings alike.
    let store = match key.split_once('.') {
        Some(("mnemopi", _)) => "Mnemopi",
        Some(("hindsight", _)) => "Hindsight",
        Some(("sharpshooter", _)) => "Sharpshooter",
        Some(("memories", _)) => settings_catalog::lookup_group(lang, "Local").unwrap_or("Local"),
        _ => return name.into(),
    };
    if name.contains(store) {
        name.into()
    } else {
        format!("{store}: {name}").into()
    }
}

fn own(lang: Language, key: &str) -> Option<&'static str> {
    let [ko, jp, zh, es] = match key {
        "language" => ["답변 언어", "回答の言語", "回复语言", "Idioma de respuesta"],
        "timezone" => ["시간대", "タイムゾーン", "时区", "Zona horaria"],
        "persona.active" => ["페르소나", "ペルソナ", "人格", "Persona"],
        "provider.openai_reasoning_effort" => [
            "OpenAI 추론 강도",
            "OpenAI の推論強度",
            "OpenAI 推理强度",
            "Esfuerzo de OpenAI",
        ],
        "provider.anthropic_reasoning_effort" => [
            "Anthropic 추론 강도",
            "Anthropic の推論強度",
            "Anthropic 推理强度",
            "Esfuerzo de Anthropic",
        ],
        "provider.stream_idle_timeout_secs" => [
            "응답 멈춤 제한(초)",
            "応答停止の上限(秒)",
            "响应停顿上限(秒)",
            "Pausa máxima (segundos)",
        ],
        "provider.max_retries" => [
            "속도 제한 시도 횟수",
            "レート制限時の試行回数",
            "限流时的尝试次数",
            "Intentos por límite de uso",
        ],
        "tools.profile" => [
            "도구 프로필",
            "ツールプロファイル",
            "工具配置",
            "Perfil de herramientas",
        ],
        "tools.mcp_tools" => [
            "MCP 도구 노출",
            "MCP ツールの公開",
            "MCP 工具公开方式",
            "Herramientas MCP",
        ],
        "tools.approval_mode" => ["승인 방식", "承認モード", "批准模式", "Modo de aprobación"],
        "tools.ask_policy" => ["질문 정책", "質問の方針", "提问策略", "Política de preguntas"],
        "tools.secrets_mode" => ["비밀 값 처리", "秘密情報の扱い", "机密信息处理", "Modo de secretos"],
        "compaction.mode" => ["압축 방식", "圧縮モード", "压缩模式", "Modo de compactación"],
        "messages.follow_up_mode" => [
            "후속 메시지 전달",
            "後続メッセージの送り方",
            "后续消息发送",
            "Envío de seguimientos",
        ],
        "messages.steering_mode" => [
            "진행 중 메시지 전달",
            "実行中メッセージの送り方",
            "运行中消息发送",
            "Envío durante el turno",
        ],
        "messages.interrupt_mode" => [
            "끼어드는 시점",
            "割り込みのタイミング",
            "插入时机",
            "Momento de interrupción",
        ],
        "mnemopi.scoping" => ["Mnemopi 범위", "Mnemopi の範囲", "Mnemopi 范围", "Ámbito de Mnemopi"],
        "hindsight.scoping" => [
            "Hindsight 범위",
            "Hindsight の範囲",
            "Hindsight 范围",
            "Ámbito de Hindsight",
        ],
        _ => return None,
    };
    match lang {
        Language::En => None,
        Language::Ko => Some(ko),
        Language::Jp => Some(jp),
        Language::Zh => Some(zh),
        Language::Es => Some(es),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reported_setting_is_named_in_the_language_of_the_client() {
        let ko = |key, reported| label(Language::Ko, key, reported).into_owned();
        assert_eq!(ko("language", "Reply language"), "답변 언어");
        assert_eq!(ko("tools.approval_mode", "Approval mode"), "승인 방식");
        // Two stores have a setting of this name.
        let limit = "Injection token limit";
        assert_ne!(
            ko("mnemopi.injection_token_limit", limit),
            ko("sharpshooter.injection_token_limit", limit)
        );
        assert_eq!(
            label(Language::En, "mnemopi.injection_token_limit", limit),
            "Mnemopi: Injection token limit"
        );
        assert_eq!(
            label(Language::En, "mnemopi.scoping", "Mnemopi scoping"),
            "Mnemopi scoping"
        );
        // A newer daemon may report one the client has never heard of.
        assert_eq!(ko("tools.brand_new", "Brand new"), "Brand new");
    }
}
