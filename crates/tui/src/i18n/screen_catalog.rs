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
    /// A picker whose filter left no row.
    PickerNoMatch,
    /// The title of the side-question screen.
    SideTitle,
    /// A side question whose read-only session is being forked.
    SideStarting,
    /// A side question whose child is working on the answer.
    SideAnswering,
    /// A side question whose answer is complete.
    SideDone,
    /// The placeholder before the first words of an answer arrive.
    SideWaiting,
    /// The placeholder of a side session that ended without an answer.
    SideNoAnswer,
    /// The line shown when the window is too small for the side question.
    SideHidden,
    /// The side question's key that opens the stored session; `{id}` is its id.
    SideKeyOpen,
    /// The side question's key that returns to the conversation.
    SideKeyBack,
    /// The side question's key that scrolls the answer.
    SideKeyScroll,
    /// The message boundary a side question was asked from; `{boundary}` names it.
    SideFrom,
    /// Statusline pending segment when an approval waits for a decision.
    PendingApproval,
    /// Statusline pending segment when a question waits for an answer.
    PendingQuestion,
    /// Transcript confirmation after allowing an approval always.
    NoticeApprovalAllowedAlways,
    /// Transcript confirmation after allowing an approval once.
    NoticeApprovalAllowed,
    /// Transcript confirmation after denying an approval.
    NoticeApprovalDenied,
    /// Transcript confirmation after answering an ask prompt; `{counted}` is the count phrase.
    NoticeAskAnswered,
    /// Singular answer count phrase for `NoticeAskAnswered`.
    AskAnswerCountOne,
    /// Plural answer count phrase for `NoticeAskAnswered`; `{n}` is the count.
    AskAnswerCountMany,
    /// Transcript notice when the user asks to cancel the running turn.
    NoticeCancellingTurn,
    /// Transcript notice and empty-list label when `/queue` has no queued follow-ups.
    NoticeQueueEmpty,
    /// Warning when the user submits while disconnected from the harness.
    NoticeConnectionLostNotSent,
    /// Transcript notice when a single question is withdrawn; `{reason}` names why.
    NoticeQuestionWithdrawnOne,
    /// Transcript notice when multiple questions are withdrawn; `{reason}`, `{n}`.
    NoticeQuestionWithdrawnMany,
    /// Transcript notice when a single prompt is withdrawn; `{reason}` names why.
    NoticePromptWithdrawnOne,
    /// Transcript notice when multiple prompts are withdrawn; `{reason}`, `{n}`.
    NoticePromptWithdrawnMany,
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
        Self::PickerNoMatch,
        Self::SideTitle,
        Self::SideStarting,
        Self::SideAnswering,
        Self::SideDone,
        Self::SideWaiting,
        Self::SideNoAnswer,
        Self::SideHidden,
        Self::SideKeyOpen,
        Self::SideKeyBack,
        Self::SideKeyScroll,
        Self::SideFrom,
        Self::PendingApproval,
        Self::PendingQuestion,
        Self::NoticeApprovalAllowedAlways,
        Self::NoticeApprovalAllowed,
        Self::NoticeApprovalDenied,
        Self::NoticeAskAnswered,
        Self::AskAnswerCountOne,
        Self::AskAnswerCountMany,
        Self::NoticeCancellingTurn,
        Self::NoticeQueueEmpty,
        Self::NoticeConnectionLostNotSent,
        Self::NoticeQuestionWithdrawnOne,
        Self::NoticeQuestionWithdrawnMany,
        Self::NoticePromptWithdrawnOne,
        Self::NoticePromptWithdrawnMany,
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

        (L::En, K::PickerLoading) => "loading",
        (L::Ko, K::PickerLoading) => "불러오는 중",
        (L::Jp, K::PickerLoading) => "読み込み中",
        (L::Zh, K::PickerLoading) => "加载中",
        (L::Es, K::PickerLoading) => "cargando",

        (L::En, K::PromptQuestion) => "question",
        (L::Ko, K::PromptQuestion) => "질문",
        (L::Jp, K::PromptQuestion) => "質問",
        (L::Zh, K::PromptQuestion) => "问题",
        (L::Es, K::PromptQuestion) => "pregunta",

        (L::En, K::BannerReconnecting) => "reconnecting",
        (L::Ko, K::BannerReconnecting) => "다시 연결하는 중",
        (L::Jp, K::BannerReconnecting) => "再接続中",
        (L::Zh, K::BannerReconnecting) => "正在重新连接",
        (L::Es, K::BannerReconnecting) => "reconectando",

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
        (L::En, K::PickerNoMatch) => "nothing matches that filter",
        (L::Ko, K::PickerNoMatch) => "필터와 맞는 항목 없음",
        (L::Jp, K::PickerNoMatch) => "フィルターに合う項目なし",
        (L::Zh, K::PickerNoMatch) => "没有符合筛选的项目",
        (L::Es, K::PickerNoMatch) => "nada coincide con el filtro",
        (L::En, K::SideTitle) => "Side question",
        (L::Ko, K::SideTitle) => "곁가지 질문",
        (L::Jp, K::SideTitle) => "サイド質問",
        (L::Zh, K::SideTitle) => "旁支提问",
        (L::Es, K::SideTitle) => "Pregunta aparte",
        (L::En, K::SideStarting) => "starting a read-only side session",
        (L::Ko, K::SideStarting) => "읽기 전용 곁가지 세션을 시작하는 중",
        (L::Jp, K::SideStarting) => "読み取り専用のサイドセッションを開始中",
        (L::Zh, K::SideStarting) => "正在启动只读旁支会话",
        (L::Es, K::SideStarting) => "iniciando una sesión aparte de solo lectura",
        (L::En, K::SideAnswering) => "the side session is answering",
        (L::Ko, K::SideAnswering) => "곁가지 세션이 답하는 중",
        (L::Jp, K::SideAnswering) => "サイドセッションが回答中",
        (L::Zh, K::SideAnswering) => "旁支会话正在回答",
        (L::Es, K::SideAnswering) => "la sesión aparte está respondiendo",
        (L::En, K::SideDone) => "done; the answer is stored in this side session",
        (L::Ko, K::SideDone) => "완료. 답은 이 곁가지 세션에 저장됨",
        (L::Jp, K::SideDone) => "完了。回答はこのサイドセッションに保存済み",
        (L::Zh, K::SideDone) => "完成;答案已保存在此旁支会话中",
        (L::Es, K::SideDone) => "listo; la respuesta está guardada en esta sesión aparte",
        (L::En, K::SideWaiting) => "(waiting for the answer)",
        (L::Ko, K::SideWaiting) => "(답을 기다리는 중)",
        (L::Jp, K::SideWaiting) => "(回答を待っています)",
        (L::Zh, K::SideWaiting) => "(等待回答)",
        (L::Es, K::SideWaiting) => "(esperando la respuesta)",
        (L::En, K::SideNoAnswer) => "(the side session ended without an answer)",
        (L::Ko, K::SideNoAnswer) => "(곁가지 세션이 답 없이 끝남)",
        (L::Jp, K::SideNoAnswer) => "(サイドセッションは回答なしで終了)",
        (L::Zh, K::SideNoAnswer) => "(旁支会话结束,没有答案)",
        (L::Es, K::SideNoAnswer) => "(la sesión aparte terminó sin respuesta)",
        (L::En, K::SideHidden) => "side question hidden: window too small, esc returns",
        (L::Ko, K::SideHidden) => "곁가지 질문 숨김: 창이 너무 작음, esc로 돌아감",
        (L::Jp, K::SideHidden) => "サイド質問は非表示: ウィンドウが小さすぎます。esc で戻る",
        (L::Zh, K::SideHidden) => "旁支提问已隐藏:窗口太小,按 esc 返回",
        (L::Es, K::SideHidden) => "pregunta aparte oculta: ventana muy pequeña, esc vuelve",
        (L::En, K::SideKeyOpen) => "enter opens {id}",
        (L::Ko, K::SideKeyOpen) => "enter로 {id} 열기",
        (L::Jp, K::SideKeyOpen) => "enter で {id} を開く",
        (L::Zh, K::SideKeyOpen) => "enter 打开 {id}",
        (L::Es, K::SideKeyOpen) => "enter abre {id}",
        (L::En, K::SideKeyBack) => "esc returns to the conversation",
        (L::Ko, K::SideKeyBack) => "esc로 대화로 돌아감",
        (L::Jp, K::SideKeyBack) => "esc で会話に戻る",
        (L::Zh, K::SideKeyBack) => "esc 返回对话",
        (L::Es, K::SideKeyBack) => "esc vuelve a la conversación",
        (L::En, K::SideKeyScroll) => "↑↓ scroll",
        (L::Ko, K::SideKeyScroll) => "↑↓ 스크롤",
        (L::Jp, K::SideKeyScroll) => "↑↓ スクロール",
        (L::Zh, K::SideKeyScroll) => "↑↓ 滚动",
        (L::Es, K::SideKeyScroll) => "↑↓ desplazar",
        (L::En, K::SideFrom) => "from {boundary}",
        (L::Ko, K::SideFrom) => "{boundary}에서 시작",
        (L::Jp, K::SideFrom) => "{boundary} から",
        (L::Zh, K::SideFrom) => "自 {boundary}",
        (L::Es, K::SideFrom) => "desde {boundary}",

        (L::En, K::PendingApproval) => "approval needed",
        (L::Ko, K::PendingApproval) => "승인 필요",
        (L::Jp, K::PendingApproval) => "承認が必要",
        (L::Zh, K::PendingApproval) => "需要审批",
        (L::Es, K::PendingApproval) => "aprobación necesaria",

        (L::En, K::PendingQuestion) => "question waiting",
        (L::Ko, K::PendingQuestion) => "질문 대기 중",
        (L::Jp, K::PendingQuestion) => "質問待機中",
        (L::Zh, K::PendingQuestion) => "等待回答",
        (L::Es, K::PendingQuestion) => "pregunta en espera",

        (L::En, K::NoticeApprovalAllowedAlways) => "you always allowed {action} in this workspace; continuing",
        (L::Ko, K::NoticeApprovalAllowedAlways) => "이 작업 공간에서 {action}을(를) 항상 허용했습니다. 계속 진행합니다",
        (L::Jp, K::NoticeApprovalAllowedAlways) => "このワークスペースで {action} を常に許可しました。続行します",
        (L::Zh, K::NoticeApprovalAllowedAlways) => "已在此工作区始终允许 {action};继续执行",
        (L::Es, K::NoticeApprovalAllowedAlways) => {
            "permitiste siempre {action} en este espacio de trabajo; continuando"
        }

        (L::En, K::NoticeApprovalAllowed) => "you allowed {action}; continuing",
        (L::Ko, K::NoticeApprovalAllowed) => "{action}을(를) 허용했습니다. 계속 진행합니다",
        (L::Jp, K::NoticeApprovalAllowed) => "{action} を許可しました。続行します",
        (L::Zh, K::NoticeApprovalAllowed) => "已允许 {action};继续执行",
        (L::Es, K::NoticeApprovalAllowed) => "permitiste {action}; continuando",

        (L::En, K::NoticeApprovalDenied) => "you denied {action}: the call will not run",
        (L::Ko, K::NoticeApprovalDenied) => "{action}을(를) 거부했습니다. 호출을 실행하지 않습니다",
        (L::Jp, K::NoticeApprovalDenied) => "{action} を拒否しました。呼び出しは実行されません",
        (L::Zh, K::NoticeApprovalDenied) => "已拒绝 {action}:该调用不会执行",
        (L::Es, K::NoticeApprovalDenied) => "rechazaste {action}: la llamada no se ejecutará",

        (L::En, K::NoticeAskAnswered) => "you answered the ask tool ({counted}): the call resumes",
        (L::Ko, K::NoticeAskAnswered) => "질문에 답변했습니다({counted}). 호출을 재개합니다",
        (L::Jp, K::NoticeAskAnswered) => "質問に回答しました({counted})。呼び出しを再開します",
        (L::Zh, K::NoticeAskAnswered) => "已回答提问({counted}):调用将继续",
        (L::Es, K::NoticeAskAnswered) => "respondiste a la pregunta ({counted}): la llamada continúa",

        (L::En, K::AskAnswerCountOne) => "1 answer",
        (L::Ko, K::AskAnswerCountOne) => "답변 1개",
        (L::Jp, K::AskAnswerCountOne) => "1 件の回答",
        (L::Zh, K::AskAnswerCountOne) => "1 个回答",
        (L::Es, K::AskAnswerCountOne) => "1 respuesta",

        (L::En, K::AskAnswerCountMany) => "{n} answers",
        (L::Ko, K::AskAnswerCountMany) => "답변 {n}개",
        (L::Jp, K::AskAnswerCountMany) => "{n} 件の回答",
        (L::Zh, K::AskAnswerCountMany) => "{n} 个回答",
        (L::Es, K::AskAnswerCountMany) => "{n} respuestas",

        (L::En, K::NoticeCancellingTurn) => "cancelling the turn",
        (L::Ko, K::NoticeCancellingTurn) => "턴을 취소하는 중",
        (L::Jp, K::NoticeCancellingTurn) => "ターンをキャンセル中",
        (L::Zh, K::NoticeCancellingTurn) => "正在取消本轮",
        (L::Es, K::NoticeCancellingTurn) => "cancelando el turno",

        (L::En, K::NoticeQueueEmpty) => "no messages are waiting for the turn to end",
        (L::Ko, K::NoticeQueueEmpty) => "턴 완료를 기다리는 메시지가 없습니다",
        (L::Jp, K::NoticeQueueEmpty) => "ターン終了を待つメッセージはありません",
        (L::Zh, K::NoticeQueueEmpty) => "没有等待本轮结束的消息",
        (L::Es, K::NoticeQueueEmpty) => "no hay mensajes esperando el fin del turno",

        (L::En, K::NoticeConnectionLostNotSent) => "the harness connection is gone; the message was not sent",
        (L::Ko, K::NoticeConnectionLostNotSent) => "하네스 연결이 끊어져 메시지를 보내지 못했습니다",
        (L::Jp, K::NoticeConnectionLostNotSent) => "ハーネス接続が切れているためメッセージを送信できませんでした",
        (L::Zh, K::NoticeConnectionLostNotSent) => "与后端的连接已断开,消息未发送",
        (L::Es, K::NoticeConnectionLostNotSent) => "se perdió la conexión con el harness; el mensaje no se envió",

        (L::En, K::NoticeQuestionWithdrawnOne) => "{reason}; 1 question withdrawn",
        (L::Ko, K::NoticeQuestionWithdrawnOne) => "{reason}. 질문 1건 철회됨",
        (L::Jp, K::NoticeQuestionWithdrawnOne) => "{reason}。質問 1 件を取り下げました",
        (L::Zh, K::NoticeQuestionWithdrawnOne) => "{reason};已撤回 1 个问题",
        (L::Es, K::NoticeQuestionWithdrawnOne) => "{reason}; 1 pregunta retirada",

        (L::En, K::NoticeQuestionWithdrawnMany) => "{reason}; {n} questions withdrawn",
        (L::Ko, K::NoticeQuestionWithdrawnMany) => "{reason}. 질문 {n}건 철회됨",
        (L::Jp, K::NoticeQuestionWithdrawnMany) => "{reason}。質問 {n} 件を取り下げました",
        (L::Zh, K::NoticeQuestionWithdrawnMany) => "{reason};已撤回 {n} 个问题",
        (L::Es, K::NoticeQuestionWithdrawnMany) => "{reason}; {n} preguntas retiradas",

        (L::En, K::NoticePromptWithdrawnOne) => "{reason}; 1 prompt withdrawn",
        (L::Ko, K::NoticePromptWithdrawnOne) => "{reason}. 요청 1건 철회됨",
        (L::Jp, K::NoticePromptWithdrawnOne) => "{reason}。プロンプト 1 件を取り下げました",
        (L::Zh, K::NoticePromptWithdrawnOne) => "{reason};已撤回 1 个提示",
        (L::Es, K::NoticePromptWithdrawnOne) => "{reason}; 1 solicitud retirada",

        (L::En, K::NoticePromptWithdrawnMany) => "{reason}; {n} prompts withdrawn",
        (L::Ko, K::NoticePromptWithdrawnMany) => "{reason}. 요청 {n}건 철회됨",
        (L::Jp, K::NoticePromptWithdrawnMany) => "{reason}。プロンプト {n} 件を取り下げました",
        (L::Zh, K::NoticePromptWithdrawnMany) => "{reason};已撤回 {n} 个提示",
        (L::Es, K::NoticePromptWithdrawnMany) => "{reason}; {n} solicitudes retiradas",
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
