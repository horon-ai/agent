//! Localized user-exposed text catalog for `horon-agent` runtime, REPL,
//! turn-stop notices, tool error summaries, and external IRC consent prompts.
//!
//! Every [`AgentTextKey`] is translated across all five canonical languages
//! (`en`, `ko`, `jp`, `zh`, `es`) and falls back to `en` if a translation is
//! absent. Technical terms (`git`, `branch`, `commit`, `PR`, slash commands,
//! protocol tokens, and identifiers) remain untranslated.

use crate::Language;

/// Translation keys for user-exposed strings constructed directly by
/// `horon-agent` daemon, runtime commands, REPL, and IRC consent flows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentTextKey {
    TurnStoppedContinuationExhausted,
    TurnStoppedSwarmRuntimeLimit,
    TurnStoppedRepeatGuard,
    TurnStoppedUserInterrupted,
    TurnStoppedCoordinatorInterrupted,
    LanguageSourceDevice,
    LanguageSourceUser,
    LanguageSourceSession,
    LanguageCurrentStatus,
    LanguageUpdatedGlobalAuto,
    LanguageUpdatedGlobalExplicit,
    LanguageUpdatedSessionAuto,
    LanguageUpdatedSessionExplicit,
    LanguageResetToGlobal,
    LanguageUsageHint,
    ReplBanner,
    ReplCommandsHint,
    ReplCleared,
    ReplAvailableCommands,
    ReplHelpQuit,
    ReplHelpClear,
    ReplHelpLanguage,
    ReplHelpSkill,
    ReplHelpHelp,
    ReplActivatingSkill,
    ReplErrorPrefix,
    ToolDeniedNotice,
    ToolNeedsApprovalNotice,
    ToolUnqueuedApprovalNotice,
    ToolErrorPrefix,
    IrcConsentHeader,
    IrcConsentQuestion,
    IrcConsentAllowOnceLabel,
    IrcConsentAllowOnceDesc,
    IrcConsentAllowSessionLabel,
    IrcConsentAllowSessionDesc,
    IrcConsentAllowWorkspaceLabel,
    IrcConsentAllowWorkspaceDesc,
    IrcConsentAllowAllLabel,
    IrcConsentAllowAllDesc,
    IrcConsentDenyLabel,
    IrcConsentDenyDesc,
}

impl AgentTextKey {
    /// Complete list of keys checked by completeness tests.
    pub const ALL: &'static [Self] = &[
        Self::TurnStoppedContinuationExhausted,
        Self::TurnStoppedSwarmRuntimeLimit,
        Self::TurnStoppedRepeatGuard,
        Self::TurnStoppedUserInterrupted,
        Self::TurnStoppedCoordinatorInterrupted,
        Self::LanguageSourceDevice,
        Self::LanguageSourceUser,
        Self::LanguageSourceSession,
        Self::LanguageCurrentStatus,
        Self::LanguageUpdatedGlobalAuto,
        Self::LanguageUpdatedGlobalExplicit,
        Self::LanguageUpdatedSessionAuto,
        Self::LanguageUpdatedSessionExplicit,
        Self::LanguageResetToGlobal,
        Self::LanguageUsageHint,
        Self::ReplBanner,
        Self::ReplCommandsHint,
        Self::ReplCleared,
        Self::ReplAvailableCommands,
        Self::ReplHelpQuit,
        Self::ReplHelpClear,
        Self::ReplHelpLanguage,
        Self::ReplHelpSkill,
        Self::ReplHelpHelp,
        Self::ReplActivatingSkill,
        Self::ReplErrorPrefix,
        Self::ToolDeniedNotice,
        Self::ToolNeedsApprovalNotice,
        Self::ToolUnqueuedApprovalNotice,
        Self::ToolErrorPrefix,
        Self::IrcConsentHeader,
        Self::IrcConsentQuestion,
        Self::IrcConsentAllowOnceLabel,
        Self::IrcConsentAllowOnceDesc,
        Self::IrcConsentAllowSessionLabel,
        Self::IrcConsentAllowSessionDesc,
        Self::IrcConsentAllowWorkspaceLabel,
        Self::IrcConsentAllowWorkspaceDesc,
        Self::IrcConsentAllowAllLabel,
        Self::IrcConsentAllowAllDesc,
        Self::IrcConsentDenyLabel,
        Self::IrcConsentDenyDesc,
    ];
}

/// Resolve a translation entry with an explicit fallback to English (`en`) when
/// the requested language entry is absent or empty.
pub fn resolve_with_fallback<'a>(lang: Language, lookup: impl Fn(Language) -> Option<&'a str>) -> &'a str {
    if let Some(text) = lookup(lang).filter(|s| !s.is_empty()) {
        return text;
    }
    lookup(Language::En).filter(|s| !s.is_empty()).unwrap_or("")
}

/// Look up a raw translation template for `(lang, key)` without fallback.
pub const fn lookup_agent_text(lang: Language, key: AgentTextKey) -> Option<&'static str> {
    use AgentTextKey as K;
    use Language as L;

    let value = match (lang, key) {
        // Turn stops
        (L::En, K::TurnStoppedContinuationExhausted) => {
            "The provider stopped with {reason} after automatic continuation attempts were exhausted. Output may be incomplete."
        }
        (L::Ko, K::TurnStoppedContinuationExhausted) => {
            "자동 이어쓰기 시도를 모두 마친 뒤 프로바이더가 {reason} 상태로 중단했습니다. 출력이 일부 누락되었을 수 있습니다."
        }
        (L::Jp, K::TurnStoppedContinuationExhausted) => {
            "自動継続の試行上限に達した後、プロバイダが {reason} で停止しました。出力が不完全な場合があります。"
        }
        (L::Zh, K::TurnStoppedContinuationExhausted) => {
            "自动续写尝试已用尽，模型提供方因 {reason} 停止。输出可能不完整。"
        }
        (L::Es, K::TurnStoppedContinuationExhausted) => {
            "El proveedor se detuvo con {reason} tras agotar los intentos de continuación automática. La salida puede estar incompleta."
        }

        (L::En, K::TurnStoppedSwarmRuntimeLimit) => "Swarm child runtime limit reached",
        (L::Ko, K::TurnStoppedSwarmRuntimeLimit) => "swarm 하위 작업자 실행 시간 한도에 도달했습니다",
        (L::Jp, K::TurnStoppedSwarmRuntimeLimit) => "swarm 子ワーカーの実行時間上限に達しました",
        (L::Zh, K::TurnStoppedSwarmRuntimeLimit) => "已达到 swarm 子工作进程的运行时间上限",
        (L::Es, K::TurnStoppedSwarmRuntimeLimit) => "Se alcanzó el límite de tiempo de ejecución del worker de swarm",

        (L::En, K::TurnStoppedRepeatGuard) => "Response stopped: repeated sentence detected ({excerpt})",
        (L::Ko, K::TurnStoppedRepeatGuard) => "응답이 중단되었습니다: 동일한 문장이 반복되었습니다 ({excerpt})",
        (L::Jp, K::TurnStoppedRepeatGuard) => "応答を停止しました: 同じ文の繰り返しが検出されました ({excerpt})",
        (L::Zh, K::TurnStoppedRepeatGuard) => "响应已停止：检测到重复句子 ({excerpt})",
        (L::Es, K::TurnStoppedRepeatGuard) => "Respuesta detenida: se detectó una frase repetida ({excerpt})",

        (L::En, K::TurnStoppedUserInterrupted) => "Turn interrupted by user",
        (L::Ko, K::TurnStoppedUserInterrupted) => "사용자가 턴을 중단했습니다",
        (L::Jp, K::TurnStoppedUserInterrupted) => "ユーザーによってターンが中断されました",
        (L::Zh, K::TurnStoppedUserInterrupted) => "用户中断了当前回合",
        (L::Es, K::TurnStoppedUserInterrupted) => "Turno interrumpido por el usuario",

        (L::En, K::TurnStoppedCoordinatorInterrupted) => "Turn interrupted by coordinator",
        (L::Ko, K::TurnStoppedCoordinatorInterrupted) => "코디네이터가 턴을 중단했습니다",
        (L::Jp, K::TurnStoppedCoordinatorInterrupted) => "コーディネーターによってターンが中断されました",
        (L::Zh, K::TurnStoppedCoordinatorInterrupted) => "协调器中断了当前回合",
        (L::Es, K::TurnStoppedCoordinatorInterrupted) => "Turno interrumpido por el coordinador",

        // Source badges (shared with settings & /language)
        (L::En, K::LanguageSourceDevice) => "device",
        (L::Ko, K::LanguageSourceDevice) => "기기 감지",
        (L::Jp, K::LanguageSourceDevice) => "端末検出",
        (L::Zh, K::LanguageSourceDevice) => "设备检测",
        (L::Es, K::LanguageSourceDevice) => "dispositivo",

        (L::En, K::LanguageSourceUser) => "user",
        (L::Ko, K::LanguageSourceUser) => "직접 지정",
        (L::Jp, K::LanguageSourceUser) => "ユーザー指定",
        (L::Zh, K::LanguageSourceUser) => "手动指定",
        (L::Es, K::LanguageSourceUser) => "usuario",

        (L::En, K::LanguageSourceSession) => "session",
        (L::Ko, K::LanguageSourceSession) => "세션 지정",
        (L::Jp, K::LanguageSourceSession) => "セッション指定",
        (L::Zh, K::LanguageSourceSession) => "会话指定",
        (L::Es, K::LanguageSourceSession) => "sesión",

        // /language runtime command
        (L::En, K::LanguageCurrentStatus) => {
            "Language: {label} ({source}; supported: auto, en, ko, jp, zh, es; aliases: ja -> jp, cn -> zh)"
        }
        (L::Ko, K::LanguageCurrentStatus) => {
            "현재 언어: {label} ({source}; 지원: auto, en, ko, jp, zh, es; 별칭: ja -> jp, cn -> zh)"
        }
        (L::Jp, K::LanguageCurrentStatus) => {
            "現在の言語: {label} ({source}; 対応: auto, en, ko, jp, zh, es; 別名: ja -> jp, cn -> zh)"
        }
        (L::Zh, K::LanguageCurrentStatus) => {
            "当前语言: {label} ({source}; 支持: auto, en, ko, jp, zh, es; 别名: ja -> jp, cn -> zh)"
        }
        (L::Es, K::LanguageCurrentStatus) => {
            "Idioma actual: {label} ({source}; compatibles: auto, en, ko, jp, zh, es; alias: ja -> jp, cn -> zh)"
        }

        (L::En, K::LanguageUpdatedGlobalAuto) => {
            "Language set to auto -> {label} ({source}; saved to config.toml; applies from the next reply)"
        }
        (L::Ko, K::LanguageUpdatedGlobalAuto) => {
            "언어를 auto -> {label}({source})(으)로 되돌렸습니다 (config.toml에 저장됨, 다음 응답부터 적용)"
        }
        (L::Jp, K::LanguageUpdatedGlobalAuto) => {
            "言語を auto -> {label} ({source}) に戻しました (config.toml に保存、次の応答から反映)"
        }
        (L::Zh, K::LanguageUpdatedGlobalAuto) => {
            "已将语言重置为 auto -> {label}（{source}；已保存到 config.toml，从下一次回复生效）"
        }
        (L::Es, K::LanguageUpdatedGlobalAuto) => {
            "Idioma restablecido a auto -> {label} ({source}; guardado en config.toml; aplica desde la próxima respuesta)"
        }

        (L::En, K::LanguageUpdatedGlobalExplicit) => {
            "Language set to {label} ({source}; saved to config.toml; applies from the next reply)"
        }
        (L::Ko, K::LanguageUpdatedGlobalExplicit) => {
            "언어를 {label}({source})(으)로 설정했습니다 (config.toml에 저장됨, 다음 응답부터 적용)"
        }
        (L::Jp, K::LanguageUpdatedGlobalExplicit) => {
            "言語を {label} ({source}) に設定しました (config.toml に保存、次の応答から反映)"
        }
        (L::Zh, K::LanguageUpdatedGlobalExplicit) => {
            "已将语言设为 {label}（{source}；已保存到 config.toml，从下一次回复生效）"
        }
        (L::Es, K::LanguageUpdatedGlobalExplicit) => {
            "Idioma configurado a {label} ({source}; guardado en config.toml; aplica desde la próxima respuesta)"
        }

        (L::En, K::LanguageUpdatedSessionAuto) => {
            "Session language set to auto -> {label} ({source}; applies from the next reply)"
        }
        (L::Ko, K::LanguageUpdatedSessionAuto) => {
            "이 세션의 언어를 auto -> {label}({source})(으)로 설정했습니다 (다음 응답부터 적용)"
        }
        (L::Jp, K::LanguageUpdatedSessionAuto) => {
            "このセッションの言語を auto -> {label} ({source}) に設定しました (次の応答から反映)"
        }
        (L::Zh, K::LanguageUpdatedSessionAuto) => "已将当前会话语言设为 auto -> {label}（{source}；从下一次回复生效）",
        (L::Es, K::LanguageUpdatedSessionAuto) => {
            "Idioma de la sesión restablecido a auto -> {label} ({source}; aplica desde la próxima respuesta)"
        }

        (L::En, K::LanguageUpdatedSessionExplicit) => {
            "Session language set to {label} ({source}; applies from the next reply)"
        }
        (L::Ko, K::LanguageUpdatedSessionExplicit) => {
            "이 세션의 언어를 {label}({source})(으)로 설정했습니다 (다음 응답부터 적용)"
        }
        (L::Jp, K::LanguageUpdatedSessionExplicit) => {
            "このセッションの言語を {label} ({source}) に設定しました (次の応答から反映)"
        }
        (L::Zh, K::LanguageUpdatedSessionExplicit) => "已将当前会话语言设为 {label}（{source}；从下一次回复生效）",
        (L::Es, K::LanguageUpdatedSessionExplicit) => {
            "Idioma de la sesión configurado a {label} ({source}; aplica desde la próxima respuesta)"
        }

        (L::En, K::LanguageResetToGlobal) => "Session language override cleared; following config.toml ({label})",
        (L::Ko, K::LanguageResetToGlobal) => "세션 언어 재정의를 해제했습니다. config.toml 설정({label})을 따릅니다",
        (L::Jp, K::LanguageResetToGlobal) => {
            "セッション言語の上書きを解除しました。config.toml の設定 ({label}) に従います"
        }
        (L::Zh, K::LanguageResetToGlobal) => "已清除会话语言覆盖，将遵循 config.toml ({label})",
        (L::Es, K::LanguageResetToGlobal) => {
            "Se quitó la anulación de idioma de la sesión; sigue config.toml ({label})"
        }

        (L::En, K::LanguageUsageHint) => "Usage: /language [auto|en|ko|jp|zh|es|session <lang>|reset]",
        (L::Ko, K::LanguageUsageHint) => "사용법: /language [auto|en|ko|jp|zh|es|session <lang>|reset]",
        (L::Jp, K::LanguageUsageHint) => "使い方: /language [auto|en|ko|jp|zh|es|session <lang>|reset]",
        (L::Zh, K::LanguageUsageHint) => "用法: /language [auto|en|ko|jp|zh|es|session <lang>|reset]",
        (L::Es, K::LanguageUsageHint) => "Uso: /language [auto|en|ko|jp|zh|es|session <lang>|reset]",

        // REPL
        (L::En, K::ReplBanner) => "horon-agent Interactive REPL (type 'exit' or Ctrl+D to quit)",
        (L::Ko, K::ReplBanner) => "horon-agent 대화형 REPL ('exit' 또는 Ctrl+D로 종료)",
        (L::Jp, K::ReplBanner) => "horon-agent 対話型 REPL ('exit' または Ctrl+D で終了)",
        (L::Zh, K::ReplBanner) => "horon-agent 交互式 REPL（输入 'exit' 或按 Ctrl+D 退出）",
        (L::Es, K::ReplBanner) => "horon-agent REPL interactivo (escribe 'exit' o Ctrl+D para salir)",

        (L::En, K::ReplCommandsHint) => "Commands: /clear, /language, /help, /quit",
        (L::Ko, K::ReplCommandsHint) => "명령어: /clear, /language, /help, /quit",
        (L::Jp, K::ReplCommandsHint) => "コマンド: /clear, /language, /help, /quit",
        (L::Zh, K::ReplCommandsHint) => "命令: /clear, /language, /help, /quit",
        (L::Es, K::ReplCommandsHint) => "Comandos: /clear, /language, /help, /quit",

        (L::En, K::ReplCleared) => "Conversation cleared.",
        (L::Ko, K::ReplCleared) => "대화 기록을 비웠습니다.",
        (L::Jp, K::ReplCleared) => "会話履歴をクリアしました。",
        (L::Zh, K::ReplCleared) => "对话记录已清空。",
        (L::Es, K::ReplCleared) => "Conversación borrada.",

        (L::En, K::ReplAvailableCommands) => "Available commands:",
        (L::Ko, K::ReplAvailableCommands) => "사용 가능한 명령어:",
        (L::Jp, K::ReplAvailableCommands) => "利用可能なコマンド:",
        (L::Zh, K::ReplAvailableCommands) => "可用命令:",
        (L::Es, K::ReplAvailableCommands) => "Comandos disponibles:",

        (L::En, K::ReplHelpQuit) => "  /quit, /exit           - Exit the REPL",
        (L::Ko, K::ReplHelpQuit) => "  /quit, /exit           - REPL 종료",
        (L::Jp, K::ReplHelpQuit) => "  /quit, /exit           - REPL を終了",
        (L::Zh, K::ReplHelpQuit) => "  /quit, /exit           - 退出 REPL",
        (L::Es, K::ReplHelpQuit) => "  /quit, /exit           - Salir del REPL",

        (L::En, K::ReplHelpClear) => "  /clear                 - Clear conversation history",
        (L::Ko, K::ReplHelpClear) => "  /clear                 - 대화 기록 비우기",
        (L::Jp, K::ReplHelpClear) => "  /clear                 - 会話履歴をクリア",
        (L::Zh, K::ReplHelpClear) => "  /clear                 - 清空对话历史",
        (L::Es, K::ReplHelpClear) => "  /clear                 - Borrar el historial",

        (L::En, K::ReplHelpLanguage) => "  /language [code]       - Show or change language (auto, en, ko, jp, zh, es)",
        (L::Ko, K::ReplHelpLanguage) => "  /language [code]       - 언어 확인 또는 변경 (auto, en, ko, jp, zh, es)",
        (L::Jp, K::ReplHelpLanguage) => "  /language [code]       - 言語の確認または変更 (auto, en, ko, jp, zh, es)",
        (L::Zh, K::ReplHelpLanguage) => "  /language [code]       - 查看或切换语言 (auto, en, ko, jp, zh, es)",
        (L::Es, K::ReplHelpLanguage) => "  /language [code]       - Ver o cambiar idioma (auto, en, ko, jp, zh, es)",

        (L::En, K::ReplHelpSkill) => "  /<skill> [msg]         - Activate a skill",
        (L::Ko, K::ReplHelpSkill) => "  /<skill> [msg]         - skill 활성화",
        (L::Jp, K::ReplHelpSkill) => "  /<skill> [msg]         - skill を有効化",
        (L::Zh, K::ReplHelpSkill) => "  /<skill> [msg]         - 启用 skill",
        (L::Es, K::ReplHelpSkill) => "  /<skill> [msg]         - Activar un skill",

        (L::En, K::ReplHelpHelp) => "  /help                  - Show this help",
        (L::Ko, K::ReplHelpHelp) => "  /help                  - 이 도움말 표시",
        (L::Jp, K::ReplHelpHelp) => "  /help                  - このヘルプを表示",
        (L::Zh, K::ReplHelpHelp) => "  /help                  - 显示此帮助",
        (L::Es, K::ReplHelpHelp) => "  /help                  - Mostrar esta ayuda",

        (L::En, K::ReplActivatingSkill) => "[Activating skill: {skill}]",
        (L::Ko, K::ReplActivatingSkill) => "[skill 활성화 중: {skill}]",
        (L::Jp, K::ReplActivatingSkill) => "[skill を有効化中: {skill}]",
        (L::Zh, K::ReplActivatingSkill) => "[正在启用 skill: {skill}]",
        (L::Es, K::ReplActivatingSkill) => "[Activando skill: {skill}]",

        (L::En, K::ReplErrorPrefix) => "Error: {error}",
        (L::Ko, K::ReplErrorPrefix) => "오류: {error}",
        (L::Jp, K::ReplErrorPrefix) => "エラー: {error}",
        (L::Zh, K::ReplErrorPrefix) => "错误: {error}",
        (L::Es, K::ReplErrorPrefix) => "Error: {error}",

        // Tool error / approval user summaries
        (L::En, K::ToolDeniedNotice) => "Tool '{tool}' was denied (request {request_id}). Nothing was executed.",
        (L::Ko, K::ToolDeniedNotice) => {
            "도구 '{tool}' 실행이 거부되었습니다 (요청 {request_id}). 아무 작업도 실행되지 않았습니다."
        }
        (L::Jp, K::ToolDeniedNotice) => {
            "ツール '{tool}' の実行は拒否されました (リクエスト {request_id})。何も実行されていません。"
        }
        (L::Zh, K::ToolDeniedNotice) => "工具 '{tool}' 已被拒绝（请求 {request_id}）。未执行任何操作。",
        (L::Es, K::ToolDeniedNotice) => {
            "Se denegó la herramienta '{tool}' (solicitud {request_id}). No se ejecutó nada."
        }

        (L::En, K::ToolNeedsApprovalNotice) => {
            "Tool '{tool}' needs approval before running: {reason} (request {request_id})."
        }
        (L::Ko, K::ToolNeedsApprovalNotice) => {
            "도구 '{tool}'을(를) 실행하려면 승인이 필요합니다: {reason} (요청 {request_id})."
        }
        (L::Jp, K::ToolNeedsApprovalNotice) => {
            "ツール '{tool}' の実行には承認が必要です: {reason} (リクエスト {request_id})。"
        }
        (L::Zh, K::ToolNeedsApprovalNotice) => "运行工具 '{tool}' 前需要审批: {reason}（请求 {request_id}）。",
        (L::Es, K::ToolNeedsApprovalNotice) => {
            "La herramienta '{tool}' requiere aprobación antes de ejecutarse: {reason} (solicitud {request_id})."
        }

        (L::En, K::ToolUnqueuedApprovalNotice) => {
            "Tool '{tool}' needs approval ({reason}), but the request could not be queued. Nothing was executed."
        }
        (L::Ko, K::ToolUnqueuedApprovalNotice) => {
            "도구 '{tool}'에 승인이 필요하지만 ({reason}) 승인 대기열에 등록하지 못했습니다. 아무 작업도 실행되지 않았습니다."
        }
        (L::Jp, K::ToolUnqueuedApprovalNotice) => {
            "ツール '{tool}' には承認が必要ですが ({reason})、キューに登録できませんでした。何も実行されていません。"
        }
        (L::Zh, K::ToolUnqueuedApprovalNotice) => {
            "工具 '{tool}' 需要审批 ({reason})，但无法加入审批队列。未执行任何操作。"
        }
        (L::Es, K::ToolUnqueuedApprovalNotice) => {
            "La herramienta '{tool}' requiere aprobación ({reason}), pero no pudo ponerse en cola. No se ejecutó nada."
        }

        (L::En, K::ToolErrorPrefix) => "Tool '{tool}' failed: {error}",
        (L::Ko, K::ToolErrorPrefix) => "도구 '{tool}' 실행 실패: {error}",
        (L::Jp, K::ToolErrorPrefix) => "ツール '{tool}' が失敗しました: {error}",
        (L::Zh, K::ToolErrorPrefix) => "工具 '{tool}' 执行失败: {error}",
        (L::Es, K::ToolErrorPrefix) => "Error en la herramienta '{tool}': {error}",

        // External IRC consent prompt (English labels match consent.rs OPT_* constants verbatim)
        (L::En, K::IrcConsentHeader) => "External IRC",
        (L::Ko, K::IrcConsentHeader) => "외부 IRC",
        (L::Jp, K::IrcConsentHeader) => "外部 IRC",
        (L::Zh, K::IrcConsentHeader) => "外部 IRC",
        (L::Es, K::IrcConsentHeader) => "IRC externo",

        (L::En, K::IrcConsentQuestion) => {
            "External IRC message from {sender} ({sender_cwd}) to {target}{preview}. Allow?"
        }
        (L::Ko, K::IrcConsentQuestion) => {
            "{sender} ({sender_cwd})에서 {target}(으)로 보내는 외부 IRC 메시지입니다{preview}. 허용할까요?"
        }
        (L::Jp, K::IrcConsentQuestion) => {
            "{sender} ({sender_cwd}) から {target} への外部 IRC メッセージです{preview}。許可しますか？"
        }
        (L::Zh, K::IrcConsentQuestion) => {
            "来自 {sender} ({sender_cwd}) 发往 {target} 的外部 IRC 消息{preview}。是否允许？"
        }
        (L::Es, K::IrcConsentQuestion) => {
            "Mensaje IRC externo de {sender} ({sender_cwd}) para {target}{preview}. ¿Permitir?"
        }

        (L::En, K::IrcConsentAllowOnceLabel) => "Allow once (+ 1 reply)",
        (L::Ko, K::IrcConsentAllowOnceLabel) => "한 번 허용 (답장 1회 포함)",
        (L::Jp, K::IrcConsentAllowOnceLabel) => "今回のみ許可 (返信1回含む)",
        (L::Zh, K::IrcConsentAllowOnceLabel) => "仅允许本次（含 1 次回复）",
        (L::Es, K::IrcConsentAllowOnceLabel) => "Permitir una vez (+ 1 respuesta)",

        (L::En, K::IrcConsentAllowOnceDesc) => "Deliver only this message and one reply",
        (L::Ko, K::IrcConsentAllowOnceDesc) => "이번 메시지와 답장 1회만 허용합니다",
        (L::Jp, K::IrcConsentAllowOnceDesc) => "このメッセージと返信1回のみを許可します",
        (L::Zh, K::IrcConsentAllowOnceDesc) => "仅允许投递此消息及一次回复",
        (L::Es, K::IrcConsentAllowOnceDesc) => "Entregar solo este mensaje y una respuesta",

        (L::En, K::IrcConsentAllowSessionLabel) => "Allow this session pair",
        (L::Ko, K::IrcConsentAllowSessionLabel) => "이 세션 쌍 허용",
        (L::Jp, K::IrcConsentAllowSessionLabel) => "このセッションペアを許可",
        (L::Zh, K::IrcConsentAllowSessionLabel) => "允许此会话对",
        (L::Es, K::IrcConsentAllowSessionLabel) => "Permitir este par de sesiones",

        (L::En, K::IrcConsentAllowSessionDesc) => "Allow messages between these two sessions until either ends",
        (L::Ko, K::IrcConsentAllowSessionDesc) => "두 세션 중 하나가 끝날 때까지 서로의 메시지를 허용합니다",
        (L::Jp, K::IrcConsentAllowSessionDesc) => "いずれかのセッションが終了するまで双方のメッセージを許可します",
        (L::Zh, K::IrcConsentAllowSessionDesc) => "任一会话结束前允许这两个会话互通消息",
        (L::Es, K::IrcConsentAllowSessionDesc) => "Permitir mensajes entre estas dos sesiones hasta que alguna termine",

        (L::En, K::IrcConsentAllowWorkspaceLabel) => "Allow same workspace",
        (L::Ko, K::IrcConsentAllowWorkspaceLabel) => "같은 워크스페이스 허용",
        (L::Jp, K::IrcConsentAllowWorkspaceLabel) => "同じワークスペースを許可",
        (L::Zh, K::IrcConsentAllowWorkspaceLabel) => "允许同一工作区",
        (L::Es, K::IrcConsentAllowWorkspaceLabel) => "Permitir el mismo workspace",

        (L::En, K::IrcConsentAllowWorkspaceDesc) => "Allow external IRC from sessions sharing this workspace",
        (L::Ko, K::IrcConsentAllowWorkspaceDesc) => "이 워크스페이스를 공유하는 세션의 외부 IRC를 허용합니다",
        (L::Jp, K::IrcConsentAllowWorkspaceDesc) => "このワークスペースを共有するセッションからの外部 IRC を許可します",
        (L::Zh, K::IrcConsentAllowWorkspaceDesc) => "允许共享此工作区的会话发送外部 IRC",
        (L::Es, K::IrcConsentAllowWorkspaceDesc) => "Permitir IRC externo desde sesiones en este mismo workspace",

        (L::En, K::IrcConsentAllowAllLabel) => "Allow all external sessions",
        (L::Ko, K::IrcConsentAllowAllLabel) => "모든 외부 세션 허용",
        (L::Jp, K::IrcConsentAllowAllLabel) => "すべての外部セッションを許可",
        (L::Zh, K::IrcConsentAllowAllLabel) => "允许所有外部会话",
        (L::Es, K::IrcConsentAllowAllLabel) => "Permitir todas las sesiones externas",

        (L::En, K::IrcConsentAllowAllDesc) => "Allow external IRC from any session in this daemon",
        (L::Ko, K::IrcConsentAllowAllDesc) => "이 데몬의 모든 세션에서 오는 외부 IRC를 허용합니다",
        (L::Jp, K::IrcConsentAllowAllDesc) => "このデーモン上のすべてのセッションからの外部 IRC を許可します",
        (L::Zh, K::IrcConsentAllowAllDesc) => "允许此守护进程中任意会话的外部 IRC",
        (L::Es, K::IrcConsentAllowAllDesc) => "Permitir IRC externo de cualquier sesión en este daemon",

        (L::En, K::IrcConsentDenyLabel) => "Deny and block this session",
        (L::Ko, K::IrcConsentDenyLabel) => "거부하고 이 세션 차단",
        (L::Jp, K::IrcConsentDenyLabel) => "拒否してこのセッションをブロック",
        (L::Zh, K::IrcConsentDenyLabel) => "拒绝并屏蔽此会话",
        (L::Es, K::IrcConsentDenyLabel) => "Denegar y bloquear esta sesión",

        (L::En, K::IrcConsentDenyDesc) => "Reject this message and block future messages from this sender",
        (L::Ko, K::IrcConsentDenyDesc) => "이번 메시지를 거부하고 이 발신자의 이후 메시지도 차단합니다",
        (L::Jp, K::IrcConsentDenyDesc) => "このメッセージを拒否し、今後の送信元メッセージもブロックします",
        (L::Zh, K::IrcConsentDenyDesc) => "拒绝此消息并屏蔽该发送方的后续消息",
        (L::Es, K::IrcConsentDenyDesc) => "Rechazar este mensaje y bloquear mensajes futuros de este remitente",
    };
    Some(value)
}

/// Look up a localized string for `(lang, key)`, falling back to English (`en`)
/// if a translation entry is absent.
pub fn agent_text(lang: Language, key: AgentTextKey) -> &'static str {
    resolve_with_fallback(lang, |candidate| lookup_agent_text(candidate, key))
}

/// Format an incomplete-turn stop notice in `lang`.
pub fn format_incomplete_turn_stop(lang: Language, reason: &str) -> String {
    agent_text(lang, AgentTextKey::TurnStoppedContinuationExhausted).replace("{reason}", reason)
}

/// Format a repeat-guard stop notice in `lang`.
pub fn format_repeat_guard_stop(lang: Language, excerpt: &str) -> String {
    agent_text(lang, AgentTextKey::TurnStoppedRepeatGuard).replace("{excerpt}", excerpt)
}

/// Format a `/language` status or update line in `lang`, including source label.
pub fn format_language_status(lang: Language, key: AgentTextKey, active: Language, source_key: AgentTextKey) -> String {
    let source = agent_text(lang, source_key);
    agent_text(lang, key)
        .replace("{label}", active.label())
        .replace("{source}", source)
}

/// Format a REPL skill-activation line in `lang`.
pub fn format_repl_skill(lang: Language, skill: &str) -> String {
    agent_text(lang, AgentTextKey::ReplActivatingSkill).replace("{skill}", skill)
}

/// Format a REPL error line in `lang`.
pub fn format_repl_error(lang: Language, error: &str) -> String {
    agent_text(lang, AgentTextKey::ReplErrorPrefix).replace("{error}", error)
}

/// Format a user-visible tool error notice in `lang`.
pub fn format_tool_error(lang: Language, tool: &str, error: &str) -> String {
    agent_text(lang, AgentTextKey::ToolErrorPrefix)
        .replace("{tool}", tool)
        .replace("{error}", error)
}

/// Format a user-visible tool approval refusal notice in `lang`.
pub fn format_tool_denied(lang: Language, tool: &str, request_id: &str) -> String {
    agent_text(lang, AgentTextKey::ToolDeniedNotice)
        .replace("{tool}", tool)
        .replace("{request_id}", request_id)
}

/// Format an external IRC consent question in `lang`.
pub fn format_irc_consent_question(
    lang: Language,
    sender: &str,
    sender_cwd: &str,
    target: &str,
    preview: &str,
) -> String {
    agent_text(lang, AgentTextKey::IrcConsentQuestion)
        .replace("{sender}", sender)
        .replace("{sender_cwd}", sender_cwd)
        .replace("{target}", target)
        .replace("{preview}", preview)
}

/// Return true if `selected` matches any language's translation of `key`.
pub fn matches_any_language(key: AgentTextKey, selected: &str) -> bool {
    let trimmed = selected.trim();
    Language::ALL
        .iter()
        .any(|&lang| agent_text(lang, key).eq_ignore_ascii_case(trimmed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_agent_text_key_is_present_for_all_five_languages() {
        for &key in AgentTextKey::ALL {
            let en = lookup_agent_text(Language::En, key).expect("en entry must exist");
            assert!(!en.trim().is_empty(), "empty en entry for {key:?}");
            for lang in Language::ALL {
                let entry = lookup_agent_text(lang, key)
                    .unwrap_or_else(|| panic!("missing translation for ({lang:?}, {key:?})"));
                assert!(!entry.trim().is_empty(), "empty translation for ({lang:?}, {key:?})");
            }
        }
    }

    #[test]
    fn missing_translation_falls_back_to_english() {
        let resolved = resolve_with_fallback(Language::Ko, |lang| match lang {
            Language::En => Some("English fallback"),
            _ => None,
        });
        assert_eq!(resolved, "English fallback");

        let resolved_empty = resolve_with_fallback(Language::Jp, |lang| match lang {
            Language::En => Some("English fallback"),
            Language::Jp => Some(""),
            _ => None,
        });
        assert_eq!(resolved_empty, "English fallback");
    }

    #[test]
    fn localized_irc_option_labels_match_across_all_five_languages() {
        for lang in Language::ALL {
            let allow_once = agent_text(lang, AgentTextKey::IrcConsentAllowOnceLabel);
            let deny = agent_text(lang, AgentTextKey::IrcConsentDenyLabel);
            assert!(matches_any_language(AgentTextKey::IrcConsentAllowOnceLabel, allow_once));
            assert!(matches_any_language(AgentTextKey::IrcConsentDenyLabel, deny));
            assert!(!matches_any_language(AgentTextKey::IrcConsentAllowOnceLabel, deny));
        }
    }
}
