//! Strings of the redesigned screen across the five canonical languages.
//!
//! Kept apart from [`super::ui_catalog`] so neither file outgrows the
//! repository's size budget; [`super::screen`] reads it with the same English
//! fallback as [`super::ui`].

use horon_agent_tool_types::Language;

/// Typed keys for the redesigned screen's strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScreenKey {
    /// A tool call whose arguments are still arriving.
    ToolStatePreparing,
    /// A running call the reader stopped with the turn.
    ToolStateCancelled,
    /// A running call its turn ended for another reason.
    ToolStateEnded,
    /// A finished call that printed nothing.
    ToolNoOutput,
    /// The divider between a call's arguments and its output.
    ToolOutputLabel,
    /// A diff card whose whole output the client kept.
    ToolFullOutput,
    /// A preview cut at its right edge.
    ToolCut,
    /// Rows of output below the preview.
    ToolMoreLines,
    /// The key that shows a call's whole output.
    ToolExpandHint,
    /// The key that folds an expanded call.
    ToolCollapseHint,
    /// Files of a diff beyond the preview.
    DiffMoreFiles,
    /// A diff that creates its file.
    DiffNewFile,
    /// A diff that removes its file.
    DiffDeletedFile,
    /// The header of the model's reasoning.
    ThinkingLabel,
    /// The start screen's hint for the slash key.
    TipCommands,
    /// The start screen's hint for the at key.
    TipMention,
    /// The start screen's hint for the effort key.
    TipEffort,
    /// The start screen's hint for help.
    TipHelp,
    /// The input dock's hint for the submit key.
    HintSend,
    /// The input dock's hint for a new line.
    HintNewline,
    /// The input dock's hint for stopping a turn.
    HintStop,
    /// The input dock's hint for queueing a follow-up.
    HintQueue,
    /// A slash popup with nothing that matches.
    PopupNoMatches,
    /// A file popup with nothing that matches.
    PopupNoFiles,
    /// A picker with no rows.
    PickerEmpty,
    /// A picker waiting for its rows.
    PickerLoading,
    /// The header of a question the model asked.
    PromptQuestion,
    /// The banner while the bridge reconnects.
    BannerReconnecting,
    /// Lines of a banner message past its first.
    BannerMoreLines,
    /// Rows hidden above a list's window.
    MoreAbove,
    // lane: conversation (add keys for this lane below this line)
    // lane: tools (add keys for this lane below this line)
    /// The verb in front of a skill's address on a tool card.
    ToolSkillRead,
    /// A diff of a file whose text does not change.
    DiffNoTextChanges,
    // lane: dock (add keys for this lane below this line)
    /// The title of an approval card, before the tool's name.
    ApprovalNeeded,
    /// An argument popup with nothing that matches.
    PopupNoValues,
    /// Rows a popup cannot show below its window.
    PopupMore,
    // lane: panels (add keys for this lane below this line)
    // lane: gallery (add keys for this lane below this line)
}

impl ScreenKey {
    /// Every key, for the test that every language has every string.
    pub const ALL: &'static [Self] = &[
        Self::ToolStatePreparing,
        Self::ToolStateCancelled,
        Self::ToolStateEnded,
        Self::ToolNoOutput,
        Self::ToolOutputLabel,
        Self::ToolFullOutput,
        Self::ToolCut,
        Self::ToolMoreLines,
        Self::ToolExpandHint,
        Self::ToolCollapseHint,
        Self::DiffMoreFiles,
        Self::DiffNewFile,
        Self::DiffDeletedFile,
        Self::ThinkingLabel,
        Self::TipCommands,
        Self::TipMention,
        Self::TipEffort,
        Self::TipHelp,
        Self::HintSend,
        Self::HintNewline,
        Self::HintStop,
        Self::HintQueue,
        Self::PopupNoMatches,
        Self::PopupNoFiles,
        Self::PickerEmpty,
        Self::PickerLoading,
        Self::PromptQuestion,
        Self::BannerReconnecting,
        Self::BannerMoreLines,
        Self::MoreAbove,
        // lane: conversation
        // lane: tools
        Self::ToolSkillRead,
        Self::DiffNoTextChanges,
        // lane: dock
        Self::ApprovalNeeded,
        Self::PopupNoValues,
        Self::PopupMore,
        // lane: panels
        // lane: gallery
    ];
}

/// The string for `key` in `lang`, if that language has one.
pub const fn lookup(lang: Language, key: ScreenKey) -> Option<&'static str> {
    use Language as L;
    use ScreenKey as K;
    let value = match (lang, key) {
        (L::En, K::ToolStatePreparing) => "preparing",
        (L::Ko, K::ToolStatePreparing) => "준비 중",
        (L::Jp, K::ToolStatePreparing) => "準備中",
        (L::Zh, K::ToolStatePreparing) => "准备中",
        (L::Es, K::ToolStatePreparing) => "preparando",

        (L::En, K::ToolStateCancelled) => "cancelled",
        (L::Ko, K::ToolStateCancelled) => "취소됨",
        (L::Jp, K::ToolStateCancelled) => "キャンセル済み",
        (L::Zh, K::ToolStateCancelled) => "已取消",
        (L::Es, K::ToolStateCancelled) => "cancelada",

        (L::En, K::ToolStateEnded) => "ended",
        (L::Ko, K::ToolStateEnded) => "종료됨",
        (L::Jp, K::ToolStateEnded) => "終了",
        (L::Zh, K::ToolStateEnded) => "已结束",
        (L::Es, K::ToolStateEnded) => "terminada",

        (L::En, K::ToolNoOutput) => "no output",
        (L::Ko, K::ToolNoOutput) => "출력 없음",
        (L::Jp, K::ToolNoOutput) => "出力なし",
        (L::Zh, K::ToolNoOutput) => "无输出",
        (L::Es, K::ToolNoOutput) => "sin salida",

        (L::En, K::ToolOutputLabel) => "Output",
        (L::Ko, K::ToolOutputLabel) => "출력",
        (L::Jp, K::ToolOutputLabel) => "出力",
        (L::Zh, K::ToolOutputLabel) => "输出",
        (L::Es, K::ToolOutputLabel) => "Salida",

        (L::En, K::ToolFullOutput) => "full output",
        (L::Ko, K::ToolFullOutput) => "전체 출력",
        (L::Jp, K::ToolFullOutput) => "全出力",
        (L::Zh, K::ToolFullOutput) => "完整输出",
        (L::Es, K::ToolFullOutput) => "salida completa",

        (L::En, K::ToolCut) => "cut",
        (L::Ko, K::ToolCut) => "잘림",
        (L::Jp, K::ToolCut) => "切り詰め",
        (L::Zh, K::ToolCut) => "已截断",
        (L::Es, K::ToolCut) => "recortada",

        (L::En, K::ToolMoreLines) => "+{n} lines",
        (L::Ko, K::ToolMoreLines) => "+{n}줄",
        (L::Jp, K::ToolMoreLines) => "+{n} 行",
        (L::Zh, K::ToolMoreLines) => "+{n} 行",
        (L::Es, K::ToolMoreLines) => "+{n} líneas",

        (L::En, K::ToolExpandHint) => "{key} expands",
        (L::Ko, K::ToolExpandHint) => "{key} 펼치기",
        (L::Jp, K::ToolExpandHint) => "{key} で展開",
        (L::Zh, K::ToolExpandHint) => "{key} 展开",
        (L::Es, K::ToolExpandHint) => "{key} expande",

        (L::En, K::ToolCollapseHint) => "{key} folds",
        (L::Ko, K::ToolCollapseHint) => "{key} 접기",
        (L::Jp, K::ToolCollapseHint) => "{key} で折りたたむ",
        (L::Zh, K::ToolCollapseHint) => "{key} 折叠",
        (L::Es, K::ToolCollapseHint) => "{key} pliega",

        (L::En, K::DiffMoreFiles) => "+{n} files",
        (L::Ko, K::DiffMoreFiles) => "+{n}개 파일",
        (L::Jp, K::DiffMoreFiles) => "+{n} ファイル",
        (L::Zh, K::DiffMoreFiles) => "+{n} 个文件",
        (L::Es, K::DiffMoreFiles) => "+{n} archivos",

        (L::En, K::DiffNewFile) => "new file",
        (L::Ko, K::DiffNewFile) => "새 파일",
        (L::Jp, K::DiffNewFile) => "新規ファイル",
        (L::Zh, K::DiffNewFile) => "新文件",
        (L::Es, K::DiffNewFile) => "archivo nuevo",

        (L::En, K::DiffDeletedFile) => "deleted",
        (L::Ko, K::DiffDeletedFile) => "삭제됨",
        (L::Jp, K::DiffDeletedFile) => "削除",
        (L::Zh, K::DiffDeletedFile) => "已删除",
        (L::Es, K::DiffDeletedFile) => "eliminado",

        (L::En, K::ThinkingLabel) => "thinking",
        (L::Ko, K::ThinkingLabel) => "생각",
        (L::Jp, K::ThinkingLabel) => "思考",
        (L::Zh, K::ThinkingLabel) => "思考",
        (L::Es, K::ThinkingLabel) => "pensando",

        (L::En, K::TipCommands) => "commands",
        (L::Ko, K::TipCommands) => "명령",
        (L::Jp, K::TipCommands) => "コマンド",
        (L::Zh, K::TipCommands) => "命令",
        (L::Es, K::TipCommands) => "comandos",

        (L::En, K::TipMention) => "mention a file",
        (L::Ko, K::TipMention) => "파일 언급",
        (L::Jp, K::TipMention) => "ファイル参照",
        (L::Zh, K::TipMention) => "引用文件",
        (L::Es, K::TipMention) => "mencionar archivo",

        (L::En, K::TipEffort) => "reasoning effort",
        (L::Ko, K::TipEffort) => "생각 수준",
        (L::Jp, K::TipEffort) => "推論レベル",
        (L::Zh, K::TipEffort) => "推理强度",
        (L::Es, K::TipEffort) => "esfuerzo de razonamiento",

        (L::En, K::TipHelp) => "help",
        (L::Ko, K::TipHelp) => "도움말",
        (L::Jp, K::TipHelp) => "ヘルプ",
        (L::Zh, K::TipHelp) => "帮助",
        (L::Es, K::TipHelp) => "ayuda",

        (L::En, K::HintSend) => "send",
        (L::Ko, K::HintSend) => "보내기",
        (L::Jp, K::HintSend) => "送信",
        (L::Zh, K::HintSend) => "发送",
        (L::Es, K::HintSend) => "enviar",

        (L::En, K::HintNewline) => "new line",
        (L::Ko, K::HintNewline) => "줄바꿈",
        (L::Jp, K::HintNewline) => "改行",
        (L::Zh, K::HintNewline) => "换行",
        (L::Es, K::HintNewline) => "nueva línea",

        (L::En, K::HintStop) => "stop",
        (L::Ko, K::HintStop) => "멈춤",
        (L::Jp, K::HintStop) => "停止",
        (L::Zh, K::HintStop) => "停止",
        (L::Es, K::HintStop) => "detener",

        (L::En, K::HintQueue) => "queue",
        (L::Ko, K::HintQueue) => "대기열",
        (L::Jp, K::HintQueue) => "キュー",
        (L::Zh, K::HintQueue) => "排队",
        (L::Es, K::HintQueue) => "en cola",

        (L::En, K::PopupNoMatches) => "no matching commands",
        (L::Ko, K::PopupNoMatches) => "일치하는 명령 없음",
        (L::Jp, K::PopupNoMatches) => "一致するコマンドなし",
        (L::Zh, K::PopupNoMatches) => "没有匹配的命令",
        (L::Es, K::PopupNoMatches) => "ningún comando coincide",

        (L::En, K::PopupNoFiles) => "no matching files",
        (L::Ko, K::PopupNoFiles) => "일치하는 파일 없음",
        (L::Jp, K::PopupNoFiles) => "一致するファイルなし",
        (L::Zh, K::PopupNoFiles) => "没有匹配的文件",
        (L::Es, K::PopupNoFiles) => "ningún archivo coincide",

        (L::En, K::PickerEmpty) => "nothing to show",
        (L::Ko, K::PickerEmpty) => "표시할 항목 없음",
        (L::Jp, K::PickerEmpty) => "表示する項目なし",
        (L::Zh, K::PickerEmpty) => "无可显示项目",
        (L::Es, K::PickerEmpty) => "nada que mostrar",

        (L::En, K::PickerLoading) => "loading…",
        (L::Ko, K::PickerLoading) => "불러오는 중…",
        (L::Jp, K::PickerLoading) => "読み込み中…",
        (L::Zh, K::PickerLoading) => "加载中…",
        (L::Es, K::PickerLoading) => "cargando…",

        (L::En, K::PromptQuestion) => "question",
        (L::Ko, K::PromptQuestion) => "질문",
        (L::Jp, K::PromptQuestion) => "質問",
        (L::Zh, K::PromptQuestion) => "问题",
        (L::Es, K::PromptQuestion) => "pregunta",

        (L::En, K::BannerReconnecting) => "reconnecting…",
        (L::Ko, K::BannerReconnecting) => "다시 연결하는 중…",
        (L::Jp, K::BannerReconnecting) => "再接続中…",
        (L::Zh, K::BannerReconnecting) => "正在重新连接…",
        (L::Es, K::BannerReconnecting) => "reconectando…",

        (L::En, K::BannerMoreLines) => "+{n} lines",
        (L::Ko, K::BannerMoreLines) => "+{n}줄",
        (L::Jp, K::BannerMoreLines) => "+{n} 行",
        (L::Zh, K::BannerMoreLines) => "+{n} 行",
        (L::Es, K::BannerMoreLines) => "+{n} líneas",

        (L::En, K::MoreAbove) => "{n} more above",
        (L::Ko, K::MoreAbove) => "위에 {n}개 더",
        (L::Jp, K::MoreAbove) => "上に {n} 件",
        (L::Zh, K::MoreAbove) => "上方还有 {n} 项",
        (L::Es, K::MoreAbove) => "{n} más arriba",
        // lane: conversation
        // lane: tools
        (L::En, K::ToolSkillRead) => "Read",
        (L::Ko, K::ToolSkillRead) => "읽기",
        (L::Jp, K::ToolSkillRead) => "読み取り",
        (L::Zh, K::ToolSkillRead) => "读取",
        (L::Es, K::ToolSkillRead) => "Leer",

        (L::En, K::DiffNoTextChanges) => "no text changes",
        (L::Ko, K::DiffNoTextChanges) => "텍스트 변경 없음",
        (L::Jp, K::DiffNoTextChanges) => "テキストの変更なし",
        (L::Zh, K::DiffNoTextChanges) => "无文本更改",
        (L::Es, K::DiffNoTextChanges) => "sin cambios de texto",
        // lane: dock
        (L::En, K::ApprovalNeeded) => "approval needed",
        (L::Ko, K::ApprovalNeeded) => "승인 필요",
        (L::Jp, K::ApprovalNeeded) => "承認が必要",
        (L::Zh, K::ApprovalNeeded) => "需要审批",
        (L::Es, K::ApprovalNeeded) => "aprobación requerida",

        (L::En, K::PopupNoValues) => "no matching values",
        (L::Ko, K::PopupNoValues) => "일치하는 값 없음",
        (L::Jp, K::PopupNoValues) => "一致する値なし",
        (L::Zh, K::PopupNoValues) => "没有匹配的值",
        (L::Es, K::PopupNoValues) => "ningún valor coincide",

        (L::En, K::PopupMore) => "{n} more",
        (L::Ko, K::PopupMore) => "{n}개 더",
        (L::Jp, K::PopupMore) => "あと {n} 件",
        (L::Zh, K::PopupMore) => "还有 {n} 项",
        (L::Es, K::PopupMore) => "{n} más",
        // lane: panels
        // lane: gallery
    };
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_has_every_screen_string() {
        for lang in [Language::En, Language::Ko, Language::Jp, Language::Zh, Language::Es] {
            for key in ScreenKey::ALL {
                let value = lookup(lang, *key).unwrap_or_else(|| panic!("{lang:?} lacks {key:?}"));
                assert!(!value.trim().is_empty(), "{lang:?} {key:?} is blank");
            }
        }
    }
}
