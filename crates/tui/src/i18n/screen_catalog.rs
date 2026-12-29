//! Strings of the redesigned screen across the five canonical languages.
//!
//! Kept apart from [`super::ui_catalog`] so neither file outgrows the
//! repository's size budget; [`super::screen`] reads it with the same English
//! fallback as [`super::ui`].

use horon_agent_tool_types::Language;

/// Typed keys for the redesigned screen's strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScreenKey {
    /// A `SKILL.md` that `/skills` cannot list.
    SkillUnusable,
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
    AnotherClient,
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
    /// A2UI transcript fallback card badge.
    A2uiReadOnly,
    /// Empty-list message for `/todos`.
    PickerEmptyTodos,
    /// Empty-list message for `/jobs`.
    PickerEmptyJobs,
    /// Empty-list message for prompt history search.
    PickerEmptyHistory,
    /// Empty-list message for `/fork`.
    PickerEmptyForks,
    /// Empty-list message and notice for `/links`.
    PickerEmptyLinks,
    /// Empty-list message for `/skills`.
    PickerEmptySkills,
    /// Empty-list message for `/copy`.
    PickerEmptyCopy,
    /// Transcript notice when an attached stored session has no messages yet.
    NoticeSessionEmpty,
    /// Transcript notice when a new session starts; `{id}` is the session id.
    NoticeSessionStarted,
    /// Transcript notice when an existing session is resumed; `{id}` is the session id.
    NoticeSessionResumed,
    /// Transcript warning when the session's folder is gone; `{dir}` and `{id}` are filled in.
    NoticeSessionFolderGone,
    /// Transcript notice when messages stayed queued in the session left behind; `{n}` is the count.
    NoticeSessionLeftWaiting,
    /// Transcript notice when `/todos` opens without a daemon list revision.
    NoticeTodoNoRevision,
    /// `/fork` preview heading before a recorded message.
    ForkPreviewTitle,
    /// `/fork` preview line quoting the user message; `{text}` is the message.
    ForkPreviewYou,
    /// `/fork` placeholder when a recorded message has no text.
    ForkPreviewNoText,
    /// `/fork` preview line stating how many stored messages precede the boundary; `{n}` is the count.
    ForkPreviewKept,
    /// `/fork` preview line reassuring that the original session is untouched.
    ForkPreviewOriginal,
    /// `/fork` row label returning to the parent session; `{label}` is the origin label.
    ForkReturnLabel,
    /// `/fork` detail column for the return-to-origin row.
    ForkReturnDetail,
    /// `/fork` return-row preview heading.
    ForkReturnPreviewTitle,
    /// `/fork` return-row preview session line; `{id}` is the session id.
    ForkReturnPreviewSession,
    /// `/fork` return-row preview persistence line.
    ForkReturnPreviewKept,
    /// Warning when `!` or `!!` is submitted with no command text.
    LocalShellUsage,
    /// Warning when a second `!` command is submitted while one is running.
    LocalShellBusy,
    /// Warning when the local shell directory does not exist; `{dir}` is its path.
    LocalShellBadDir,
    /// Transcript header when `!!command` starts; `{dir}` is its working directory.
    LocalShellHeaderExcluded,
    /// Transcript header when `!command` starts; `{dir}` and `{cmd}` are substituted.
    LocalShellHeaderIncluded,
    /// Transcript label before `!command` output; `{output}` is the output text.
    LocalShellOutput,
    /// Transcript footer when `!!command` finishes; `{status}` is the exit status.
    LocalShellDoneExcluded,
    /// Transcript footer when `!command` finishes; `{status}` is the exit status.
    LocalShellDoneIncluded,
    /// Warning when `/export` is invoked without a destination path.
    NoticeExportUsage,
    /// Transcript confirmation after `/rename` updates the title.
    NoticeSessionRenamed,
    /// Warning when `/effort` is invoked while disconnected.
    NoticeEffortDisconnected,
    /// Transcript notice when `/effort` is deferred until the running turn ends; `{level}`.
    NoticeEffortDeferred,
    /// Transcript confirmation when `/effort` takes effect; `{level}`.
    NoticeEffortSet,
    /// Warning when `/model` is opened while disconnected.
    NoticeModelDisconnected,
    /// Transcript notice when `/model` is deferred until the running turn ends; `{name}`.
    NoticeModelDeferred,
    /// Warning when `/record start` is run while already recording.
    NoticeRecordAlreadyRunning,
    /// Transcript notice when `/record stop` or `/record status` finds no active recording.
    NoticeRecordNone,
    /// Transcript confirmation when `/record stop` finishes; `{path}`, `{events}`.
    NoticeRecordSaved,
    /// Warning when `/replay` is run while a replay is active.
    NoticeReplayAlreadyPlaying,
    /// Warning when `/replay` is run during an active turn.
    NoticeReplayTurnRunning,
    /// Warning when `/replay` is run while an approval or question prompt is open.
    NoticeReplayPromptOpen,
    /// Title of the `/session` report panel.
    SessionInfoTitle,
    /// Empty-list message for `/resume` / `/switch`.
    PickerEmptySessions,
    /// Empty-list message for `/archived`.
    PickerEmptyArchived,
    /// Empty-list message for `/swarm`.
    PickerEmptySwarm,
    /// Empty-list message for `/tools`.
    PickerEmptyTools,
    /// Transcript notice when the client reconnects to the same session.
    NoticeReconnected,
    /// Transcript notice when the work in progress did not survive the restart.
    NoticeWorkCutOff,
    /// Transcript notice when the client reconnects to a fresh replacement session.
    NoticeReconnectedReplaced,
    /// Transcript notice when text is sent to the terminal clipboard; `{label}`, `{characters}`, `{extra}`.
    NoticeCopied,
    /// Label used for mouse selection copies.
    CopyLabelSelection,
    /// Label used for `/session` full report copies.
    CopyLabelSessionReport,
    /// `/jobs` preview hint for a cancellable background terminal.
    JobsHintCancel,
    /// `/jobs` preview hint for a non-cancellable tool-call job.
    JobsHintNoCancel,
    // lane: gallery (add keys for this lane below this line)
}

impl ScreenKey {
    /// Every key, for the test that every language has every string.
    pub const ALL: &'static [Self] = &[
        Self::SkillUnusable,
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
        Self::AnotherClient,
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
        Self::A2uiReadOnly,
        Self::PickerEmptyTodos,
        Self::PickerEmptyJobs,
        Self::PickerEmptyHistory,
        Self::PickerEmptyForks,
        Self::PickerEmptyLinks,
        Self::PickerEmptySkills,
        Self::PickerEmptyCopy,
        Self::NoticeSessionEmpty,
        Self::NoticeSessionStarted,
        Self::NoticeSessionResumed,
        Self::NoticeSessionFolderGone,
        Self::NoticeSessionLeftWaiting,
        Self::NoticeTodoNoRevision,
        Self::ForkPreviewTitle,
        Self::ForkPreviewYou,
        Self::ForkPreviewNoText,
        Self::ForkPreviewKept,
        Self::ForkPreviewOriginal,
        Self::ForkReturnLabel,
        Self::ForkReturnDetail,
        Self::ForkReturnPreviewTitle,
        Self::ForkReturnPreviewSession,
        Self::ForkReturnPreviewKept,
        Self::LocalShellUsage,
        Self::LocalShellBusy,
        Self::LocalShellBadDir,
        Self::LocalShellHeaderExcluded,
        Self::LocalShellHeaderIncluded,
        Self::LocalShellOutput,
        Self::LocalShellDoneExcluded,
        Self::LocalShellDoneIncluded,
        Self::NoticeExportUsage,
        Self::NoticeSessionRenamed,
        Self::NoticeEffortDisconnected,
        Self::NoticeEffortDeferred,
        Self::NoticeEffortSet,
        Self::NoticeModelDisconnected,
        Self::NoticeModelDeferred,
        Self::NoticeRecordAlreadyRunning,
        Self::NoticeRecordNone,
        Self::NoticeRecordSaved,
        Self::NoticeReplayAlreadyPlaying,
        Self::NoticeReplayTurnRunning,
        Self::NoticeReplayPromptOpen,
        Self::SessionInfoTitle,
        Self::PickerEmptySessions,
        Self::PickerEmptyArchived,
        Self::PickerEmptySwarm,
        Self::PickerEmptyTools,
        Self::NoticeReconnected,
        Self::NoticeWorkCutOff,
        Self::NoticeReconnectedReplaced,
        Self::NoticeCopied,
        Self::CopyLabelSelection,
        Self::CopyLabelSessionReport,
        Self::JobsHintCancel,
        Self::JobsHintNoCancel,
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
        (L::En, K::AnotherClient) => "another client",
        (L::Ko, K::AnotherClient) => "다른 클라이언트",
        (L::Jp, K::AnotherClient) => "別のクライアント",
        (L::Zh, K::AnotherClient) => "其他客户端",
        (L::Es, K::AnotherClient) => "otro cliente",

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

        (L::En, K::A2uiReadOnly) => "read-only",
        (L::Ko, K::A2uiReadOnly) => "읽기 전용",
        (L::Jp, K::A2uiReadOnly) => "読み取り専用",
        (L::Zh, K::A2uiReadOnly) => "只读",
        (L::Es, K::A2uiReadOnly) => "solo lectura",

        (L::En, K::PickerEmptyTodos) => "this session has no todos",
        (L::Ko, K::PickerEmptyTodos) => "이 세션에 할 일이 없습니다",
        (L::Jp, K::PickerEmptyTodos) => "このセッションにタスクはありません",
        (L::Zh, K::PickerEmptyTodos) => "此会话没有待办事项",
        (L::Es, K::PickerEmptyTodos) => "esta sesión no tiene tareas",

        (L::En, K::PickerEmptyJobs) => "this session is running no background work",
        (L::Ko, K::PickerEmptyJobs) => "이 세션에서 실행 중인 백그라운드 작업이 없습니다",
        (L::Jp, K::PickerEmptyJobs) => "このセッションで実行中のバックグラウンド作業はありません",
        (L::Zh, K::PickerEmptyJobs) => "此会话没有正在运行的后台任务",
        (L::Es, K::PickerEmptyJobs) => "esta sesión no tiene tareas en segundo plano",

        (L::En, K::PickerEmptyHistory) => "no earlier drafts",
        (L::Ko, K::PickerEmptyHistory) => "이전 입력 기록이 없습니다",
        (L::Jp, K::PickerEmptyHistory) => "以前の入力履歴はありません",
        (L::Zh, K::PickerEmptyHistory) => "没有更早的输入记录",
        (L::Es, K::PickerEmptyHistory) => "no hay borradores anteriores",

        (L::En, K::PickerEmptyForks) => "no recorded messages to fork from",
        (L::Ko, K::PickerEmptyForks) => "분기할 기록된 메시지가 없습니다",
        (L::Jp, K::PickerEmptyForks) => "分岐できる記録済みメッセージはありません",
        (L::Zh, K::PickerEmptyForks) => "没有可分支的已记录消息",
        (L::Es, K::PickerEmptyForks) => "no hay mensajes registrados para bifurcar",

        (L::En, K::PickerEmptyLinks) => "no http links in the recent answers",
        (L::Ko, K::PickerEmptyLinks) => "최근 답변에 HTTP 링크가 없습니다",
        (L::Jp, K::PickerEmptyLinks) => "最近の回答に HTTP リンクはありません",
        (L::Zh, K::PickerEmptyLinks) => "最近的回复中没有 HTTP 链接",
        (L::Es, K::PickerEmptyLinks) => "no hay enlaces http en las respuestas recientes",

        (L::En, K::PickerEmptySkills) => "the harness reported no skills",
        (L::Ko, K::PickerEmptySkills) => "하네스가 보고한 스킬이 없습니다",
        (L::Jp, K::PickerEmptySkills) => "ハーネスから報告されたスキルはありません",
        (L::Zh, K::PickerEmptySkills) => "后端未报告任何技能",
        (L::Es, K::PickerEmptySkills) => "el harness no informó ninguna habilidad",

        (L::En, K::PickerEmptyCopy) => "nothing to copy yet",
        (L::Ko, K::PickerEmptyCopy) => "아직 복사할 내용이 없습니다",
        (L::Jp, K::PickerEmptyCopy) => "まだコピーできる内容はありません",
        (L::Zh, K::PickerEmptyCopy) => "暂无可复制的内容",
        (L::Es, K::PickerEmptyCopy) => "todavía no hay nada que copiar",

        (L::En, K::NoticeSessionEmpty) => "the stored session has no messages",
        (L::Ko, K::NoticeSessionEmpty) => "저장된 세션에 메시지가 없습니다",
        (L::Jp, K::NoticeSessionEmpty) => "保存済みセッションにメッセージはありません",
        (L::Zh, K::NoticeSessionEmpty) => "已保存的会话没有消息",
        (L::Es, K::NoticeSessionEmpty) => "la sesión guardada no tiene mensajes",

        (L::En, K::NoticeSessionStarted) => "started a new session {id}",
        (L::Ko, K::NoticeSessionStarted) => "새 세션을 시작했습니다: {id}",
        (L::Jp, K::NoticeSessionStarted) => "新しいセッションを開始しました: {id}",
        (L::Zh, K::NoticeSessionStarted) => "已开始新会话: {id}",
        (L::Es, K::NoticeSessionStarted) => "se inició una nueva sesión {id}",

        (L::En, K::NoticeSessionResumed) => "resumed {id}",
        (L::Ko, K::NoticeSessionResumed) => "세션을 재개했습니다: {id}",
        (L::Jp, K::NoticeSessionResumed) => "セッションを再開しました: {id}",
        (L::Zh, K::NoticeSessionResumed) => "已恢复会话: {id}",
        (L::Es, K::NoticeSessionResumed) => "sesión reanudada {id}",

        (L::En, K::NoticeSessionFolderGone) => {
            "the folder of this session no longer exists: {dir}\nif you renamed it, leave with /quit and run: horon session move {id} <new folder> --apply"
        }
        (L::Ko, K::NoticeSessionFolderGone) => {
            "이 세션의 폴더가 더 이상 없습니다: {dir}\n이름을 바꿨다면 /quit으로 나간 뒤 실행하세요: horon session move {id} <새 폴더> --apply"
        }
        (L::Jp, K::NoticeSessionFolderGone) => {
            "このセッションのフォルダはもうありません: {dir}\n名前を変えた場合は /quit で終了して実行してください: horon session move {id} <新しいフォルダ> --apply"
        }
        (L::Zh, K::NoticeSessionFolderGone) => {
            "此会话的文件夹已不存在: {dir}\n如果改过名，请用 /quit 退出后运行: horon session move {id} <新文件夹> --apply"
        }
        (L::Es, K::NoticeSessionFolderGone) => {
            "la carpeta de esta sesión ya no existe: {dir}\nsi la renombraste, sal con /quit y ejecuta: horon session move {id} <carpeta nueva> --apply"
        }

        (L::En, K::NoticeSessionLeftWaiting) => "{n} message(s) sent into the session you left stay with that session",
        (L::Ko, K::NoticeSessionLeftWaiting) => "이전 세션에 보낸 메시지 {n}건은 그 세션에 남습니다",
        (L::Jp, K::NoticeSessionLeftWaiting) => "離れたセッションへ送ったメッセージ {n} 件はそのセッションに残ります",
        (L::Zh, K::NoticeSessionLeftWaiting) => "发送到上一会话的 {n} 条消息仍保留在该会话中",
        (L::Es, K::NoticeSessionLeftWaiting) => "{n} mensaje(s) enviados a la sesión anterior permanecen en esa sesión",

        (L::En, K::NoticeTodoNoRevision) => "todo: this harness does not report a list revision; the list is read-only",
        (L::Ko, K::NoticeTodoNoRevision) => "할 일: 하네스가 목록 리비전을 제공하지 않아 읽기 전용입니다",
        (L::Jp, K::NoticeTodoNoRevision) => "タスク: ハーネスがリビジョンを返さないため読み取り専用です",
        (L::Zh, K::NoticeTodoNoRevision) => "待办: 后端未提供列表版本号,当前为只读",
        (L::Es, K::NoticeTodoNoRevision) => {
            "tareas: este harness no informa una revisión de lista; la lista es de solo lectura"
        }

        (L::En, K::ForkPreviewTitle) => "fork before this recorded message",
        (L::Ko, K::ForkPreviewTitle) => "이 기록된 메시지 이전 시점으로 분기합니다",
        (L::Jp, K::ForkPreviewTitle) => "この記録済みメッセージの前で分岐します",
        (L::Zh, K::ForkPreviewTitle) => "在此已记录消息之前分支",
        (L::Es, K::ForkPreviewTitle) => "bifurcar antes de este mensaje registrado",

        (L::En, K::ForkPreviewYou) => "you: {text}",
        (L::Ko, K::ForkPreviewYou) => "나: {text}",
        (L::Jp, K::ForkPreviewYou) => "自分: {text}",
        (L::Zh, K::ForkPreviewYou) => "你: {text}",
        (L::Es, K::ForkPreviewYou) => "tú: {text}",

        (L::En, K::ForkPreviewNoText) => "(no text)",
        (L::Ko, K::ForkPreviewNoText) => "(텍스트 없음)",
        (L::Jp, K::ForkPreviewNoText) => "(テキストなし)",
        (L::Zh, K::ForkPreviewNoText) => "(无文本)",
        (L::Es, K::ForkPreviewNoText) => "(sin texto)",

        (L::En, K::ForkPreviewKept) => "the branch keeps the {n} stored messages before it",
        (L::Ko, K::ForkPreviewKept) => "새 분기는 이 앞의 저장된 메시지 {n}건을 유지합니다",
        (L::Jp, K::ForkPreviewKept) => "分岐先はその前の保存済みメッセージ {n} 件を保持します",
        (L::Zh, K::ForkPreviewKept) => "新分支会保留此前的 {n} 条已保存消息",
        (L::Es, K::ForkPreviewKept) => "la rama conserva los {n} mensajes guardados anteriores",

        (L::En, K::ForkPreviewOriginal) => "the original session keeps every message",
        (L::Ko, K::ForkPreviewOriginal) => "원본 세션에는 모든 메시지가 그대로 남습니다",
        (L::Jp, K::ForkPreviewOriginal) => "元のセッションにはすべてのメッセージが残ります",
        (L::Zh, K::ForkPreviewOriginal) => "原始会话会保留所有消息",
        (L::Es, K::ForkPreviewOriginal) => "la sesión original conserva todos los mensajes",

        (L::En, K::ForkReturnLabel) => "back to {label}",
        (L::Ko, K::ForkReturnLabel) => "{label}(으)로 돌아가기",
        (L::Jp, K::ForkReturnLabel) => "{label} へ戻る",
        (L::Zh, K::ForkReturnLabel) => "返回 {label}",
        (L::Es, K::ForkReturnLabel) => "volver a {label}",

        (L::En, K::ForkReturnDetail) => "original",
        (L::Ko, K::ForkReturnDetail) => "원본",
        (L::Jp, K::ForkReturnDetail) => "元",
        (L::Zh, K::ForkReturnDetail) => "原始",
        (L::Es, K::ForkReturnDetail) => "original",

        (L::En, K::ForkReturnPreviewTitle) => "return to the session this branch came from",
        (L::Ko, K::ForkReturnPreviewTitle) => "이 분기가 갈라져 나온 원본 세션으로 돌아갑니다",
        (L::Jp, K::ForkReturnPreviewTitle) => "この分岐元のセッションへ戻ります",
        (L::Zh, K::ForkReturnPreviewTitle) => "返回此分支来源的原始会话",
        (L::Es, K::ForkReturnPreviewTitle) => "volver a la sesión de la que salió esta rama",

        (L::En, K::ForkReturnPreviewSession) => "session {id}",
        (L::Ko, K::ForkReturnPreviewSession) => "세션 {id}",
        (L::Jp, K::ForkReturnPreviewSession) => "セッション {id}",
        (L::Zh, K::ForkReturnPreviewSession) => "会话 {id}",
        (L::Es, K::ForkReturnPreviewSession) => "sesión {id}",

        (L::En, K::ForkReturnPreviewKept) => "both this branch and the original stay stored",
        (L::Ko, K::ForkReturnPreviewKept) => "이 분기와 원본 세션 모두 저장 상태로 유지됩니다",
        (L::Jp, K::ForkReturnPreviewKept) => "この分岐と元のセッションはどちらも保存されたまま残ります",
        (L::Zh, K::ForkReturnPreviewKept) => "此分支和原始会话都会保持保存状态",
        (L::Es, K::ForkReturnPreviewKept) => "tanto esta rama como la original permanecen guardadas",

        (L::En, K::LocalShellUsage) => {
            "a local shell command needs text: `!command` runs it, `!!command` runs it without keeping the command or its output"
        }
        (L::Ko, K::LocalShellUsage) => {
            "로컬 셸 명령 내용을 입력하세요: `!명령`은 출력을 남기고 실행하며, `!!명령`은 명령과 출력을 남기지 않고 실행합니다"
        }
        (L::Jp, K::LocalShellUsage) => {
            "ローカルシェルコマンドを入力してください: `!command` は出力を残して実行、`!!command` はコマンドと出力を残さず実行します"
        }
        (L::Zh, K::LocalShellUsage) => {
            "本地 Shell 命令不能为空：`!command` 运行并保留输出，`!!command` 运行且不保留命令与输出"
        }
        (L::Es, K::LocalShellUsage) => {
            "el comando de shell local necesita texto: `!command` lo ejecuta y guarda la salida, `!!command` no guarda el comando ni su salida"
        }

        (L::En, K::LocalShellBusy) => "local shell: a command is already running; esc stops it",
        (L::Ko, K::LocalShellBusy) => "로컬 셸: 이미 실행 중인 명령이 있습니다. esc로 멈출 수 있습니다",
        (L::Jp, K::LocalShellBusy) => "ローカルシェル: すでに別のコマンドを実行中です。esc で止められます",
        (L::Zh, K::LocalShellBusy) => "本地 Shell：已有命令正在运行，按 esc 可停止",
        (L::Es, K::LocalShellBusy) => "shell local: ya hay un comando en ejecución; esc lo detiene",

        (L::En, K::LocalShellBadDir) => "local shell: {dir} is not a working directory; nothing ran",
        (L::Ko, K::LocalShellBadDir) => "로컬 셸: {dir}은 작업 디렉터리가 아니므로 실행하지 않았습니다",
        (L::Jp, K::LocalShellBadDir) => "ローカルシェル: {dir} は作業ディレクトリではないため実行しませんでした",
        (L::Zh, K::LocalShellBadDir) => "本地 Shell：{dir} 不是有效的工作目录，未执行任何命令",
        (L::Es, K::LocalShellBadDir) => "shell local: {dir} no es un directorio de trabajo; no se ejecutó nada",

        (L::En, K::LocalShellHeaderExcluded) => {
            "local shell (excluded) · {dir} · runs in this terminal, not the agent session"
        }
        (L::Ko, K::LocalShellHeaderExcluded) => "로컬 셸 (비저장) · {dir} · 에이전트 세션이 아닌 이 터미널에서 실행됨",
        (L::Jp, K::LocalShellHeaderExcluded) => {
            "ローカルシェル (非保存) · {dir} · エージェントセッションではなくこの端末で実行"
        }
        (L::Zh, K::LocalShellHeaderExcluded) => "本地 Shell (不保留) · {dir} · 在此终端运行，不进入代理会话",
        (L::Es, K::LocalShellHeaderExcluded) => {
            "shell local (excluido) · {dir} · se ejecuta en este terminal, no en la sesión del agente"
        }

        (L::En, K::LocalShellHeaderIncluded) => {
            "local shell · {dir} · runs in this terminal, not the agent session\n$ {cmd}"
        }
        (L::Ko, K::LocalShellHeaderIncluded) => "로컬 셸 · {dir} · 에이전트 세션이 아닌 이 터미널에서 실행됨\n$ {cmd}",
        (L::Jp, K::LocalShellHeaderIncluded) => {
            "ローカルシェル · {dir} · エージェントセッションではなくこの端末で実行\n$ {cmd}"
        }
        (L::Zh, K::LocalShellHeaderIncluded) => "本地 Shell · {dir} · 在此终端运行，不进入代理会话\n$ {cmd}",
        (L::Es, K::LocalShellHeaderIncluded) => {
            "shell local · {dir} · se ejecuta en este terminal, no en la sesión del agente\n$ {cmd}"
        }

        (L::En, K::LocalShellOutput) => "local shell output:\n{output}",
        (L::Ko, K::LocalShellOutput) => "로컬 셸 출력:\n{output}",
        (L::Jp, K::LocalShellOutput) => "ローカルシェル出力:\n{output}",
        (L::Zh, K::LocalShellOutput) => "本地 Shell 输出:\n{output}",
        (L::Es, K::LocalShellOutput) => "salida de shell local:\n{output}",

        (L::En, K::LocalShellDoneExcluded) => "local shell: {status}; the command and its output were not kept",
        (L::Ko, K::LocalShellDoneExcluded) => "로컬 셸: {status}. 명령과 출력을 남기지 않았습니다",
        (L::Jp, K::LocalShellDoneExcluded) => "ローカルシェル: {status}。コマンドと出力は保存しませんでした",
        (L::Zh, K::LocalShellDoneExcluded) => "本地 Shell：{status}；未保留命令及输出",
        (L::Es, K::LocalShellDoneExcluded) => "shell local: {status}; no se guardaron el comando ni su salida",

        (L::En, K::LocalShellDoneIncluded) => "local shell: {status}",
        (L::Ko, K::LocalShellDoneIncluded) => "로컬 셸: {status}",
        (L::Jp, K::LocalShellDoneIncluded) => "ローカルシェル: {status}",
        (L::Zh, K::LocalShellDoneIncluded) => "本地 Shell：{status}",
        (L::Es, K::LocalShellDoneIncluded) => "shell local: {status}",

        (L::En, K::NoticeExportUsage) => "export: name the file to write, as /export <path>",
        (L::Ko, K::NoticeExportUsage) => "내보내기: 저장할 파일 경로를 지정하세요 (/export <경로>)",
        (L::Jp, K::NoticeExportUsage) => "エクスポート: 出力ファイルパスを指定してください (/export <path>)",
        (L::Zh, K::NoticeExportUsage) => "导出：请指定输出文件路径，例如 /export <路径>",
        (L::Es, K::NoticeExportUsage) => "exportar: indica el archivo de destino, como /export <ruta>",

        (L::En, K::NoticeSessionRenamed) => "session title updated",
        (L::Ko, K::NoticeSessionRenamed) => "세션 제목이 변경되었습니다",
        (L::Jp, K::NoticeSessionRenamed) => "セッションタイトルを更新しました",
        (L::Zh, K::NoticeSessionRenamed) => "会话标题已更新",
        (L::Es, K::NoticeSessionRenamed) => "título de sesión actualizado",

        (L::En, K::NoticeEffortDisconnected) => "the harness connection is gone; the reasoning effort cannot change",
        (L::Ko, K::NoticeEffortDisconnected) => "하네스 연결이 끊어져 추론 강도를 바꿀 수 없습니다",
        (L::Jp, K::NoticeEffortDisconnected) => "ハーネス接続が切れているため推論レベルを変更できません",
        (L::Zh, K::NoticeEffortDisconnected) => "与后端的连接已断开，无法更改推理强度",
        (L::Es, K::NoticeEffortDisconnected) => {
            "se perdió la conexión con el harness; no se puede cambiar el esfuerzo de razonamiento"
        }

        (L::En, K::NoticeEffortDeferred) => {
            "the turn is still running; the reasoning effort changes to {level} once it ends"
        }
        (L::Ko, K::NoticeEffortDeferred) => "턴이 실행 중입니다. 끝나면 추론 강도를 {level}(으)로 바꿉니다",
        (L::Jp, K::NoticeEffortDeferred) => "ターン実行中です。終了後に推論レベルを {level} に変更します",
        (L::Zh, K::NoticeEffortDeferred) => "当前轮次仍在运行，结束后将把推理强度更改为 {level}",
        (L::Es, K::NoticeEffortDeferred) => {
            "el turno sigue en curso; el esfuerzo de razonamiento cambiará a {level} al terminar"
        }

        (L::En, K::NoticeEffortSet) => "reasoning effort set to {level}",
        (L::Ko, K::NoticeEffortSet) => "추론 강도를 {level}(으)로 설정했습니다",
        (L::Jp, K::NoticeEffortSet) => "推論レベルを {level} に設定しました",
        (L::Zh, K::NoticeEffortSet) => "推理强度已设为 {level}",
        (L::Es, K::NoticeEffortSet) => "esfuerzo de razonamiento establecido en {level}",

        (L::En, K::NoticeModelDisconnected) => "the harness connection is gone; there is no model to pick",
        (L::Ko, K::NoticeModelDisconnected) => "하네스 연결이 끊어져 모델을 선택할 수 없습니다",
        (L::Jp, K::NoticeModelDisconnected) => "ハーネス接続が切れているためモデルを選択できません",
        (L::Zh, K::NoticeModelDisconnected) => "与后端的连接已断开，无法选择模型",
        (L::Es, K::NoticeModelDisconnected) => "se perdió la conexión con el harness; no hay modelo para elegir",

        (L::En, K::NoticeModelDeferred) => "the turn is still running; the model changes to {name} once it ends",
        (L::Ko, K::NoticeModelDeferred) => "턴이 실행 중입니다. 끝나면 모델을 {name}(으)로 바꿉니다",
        (L::Jp, K::NoticeModelDeferred) => "ターン実行中です。終了後にモデルを {name} に変更します",
        (L::Zh, K::NoticeModelDeferred) => "当前轮次仍在运行，结束后将把模型切换为 {name}",
        (L::Es, K::NoticeModelDeferred) => "el turno sigue en curso; el modelo cambiará a {name} al terminar",

        (L::En, K::NoticeRecordAlreadyRunning) => "a recording is already running; /record stop ends it",
        (L::Ko, K::NoticeRecordAlreadyRunning) => "이미 녹화 중입니다. /record stop으로 종료하세요",
        (L::Jp, K::NoticeRecordAlreadyRunning) => "すでに録画中です。/record stop で終了します",
        (L::Zh, K::NoticeRecordAlreadyRunning) => "已在录制中；使用 /record stop 结束",
        (L::Es, K::NoticeRecordAlreadyRunning) => "ya hay una grabación en curso; /record stop la detiene",

        (L::En, K::NoticeRecordNone) => "no recording is running",
        (L::Ko, K::NoticeRecordNone) => "실행 중인 녹화가 없습니다",
        (L::Jp, K::NoticeRecordNone) => "実行中の録画はありません",
        (L::Zh, K::NoticeRecordNone) => "当前没有正在进行的录制",
        (L::Es, K::NoticeRecordNone) => "no hay ninguna grabación en curso",

        (L::En, K::NoticeRecordSaved) => "recording saved to {path} ({events} events)",
        (L::Ko, K::NoticeRecordSaved) => "녹화를 저장했습니다: {path} ({events}개 이벤트)",
        (L::Jp, K::NoticeRecordSaved) => "録画を保存しました: {path} ({events} 件のイベント)",
        (L::Zh, K::NoticeRecordSaved) => "录制已保存至 {path}（{events} 个事件）",
        (L::Es, K::NoticeRecordSaved) => "grabación guardada en {path} ({events} eventos)",

        (L::En, K::NoticeReplayAlreadyPlaying) => "a replay is already playing; press esc or q to end it",
        (L::Ko, K::NoticeReplayAlreadyPlaying) => "이미 재생 중입니다. esc 또는 q로 중지하세요",
        (L::Jp, K::NoticeReplayAlreadyPlaying) => "すでに再生中です。esc または q で停止します",
        (L::Zh, K::NoticeReplayAlreadyPlaying) => "已在回放中；按 esc 或 q 停止",
        (L::Es, K::NoticeReplayAlreadyPlaying) => "ya hay una reproducción en curso; pulsa esc o q para detenerla",

        (L::En, K::NoticeReplayTurnRunning) => "the turn is still running; /replay works once it ends",
        (L::Ko, K::NoticeReplayTurnRunning) => "턴이 실행 중입니다. 끝난 뒤 /replay를 사용할 수 있습니다",
        (L::Jp, K::NoticeReplayTurnRunning) => "ターン実行中です。終了後に /replay を使用できます",
        (L::Zh, K::NoticeReplayTurnRunning) => "当前轮次仍在运行，结束后才能使用 /replay",
        (L::Es, K::NoticeReplayTurnRunning) => "el turno sigue en curso; /replay funciona cuando termine",

        (L::En, K::NoticeReplayPromptOpen) => "answer the prompt before replaying a recording",
        (L::Ko, K::NoticeReplayPromptOpen) => "진행 중인 요청에 먼저 응답한 뒤 재생하세요",
        (L::Jp, K::NoticeReplayPromptOpen) => "再生する前に表示中のプロンプトに回答してください",
        (L::Zh, K::NoticeReplayPromptOpen) => "请先回应当前提示再回放录制",
        (L::Es, K::NoticeReplayPromptOpen) => "responde al aviso antes de reproducir una grabación",

        (L::En, K::SessionInfoTitle) => "Session Info",
        (L::Ko, K::SessionInfoTitle) => "세션 정보",
        (L::Jp, K::SessionInfoTitle) => "セッション情報",
        (L::Zh, K::SessionInfoTitle) => "会话信息",
        (L::Es, K::SessionInfoTitle) => "Información de la sesión",

        (L::En, K::PickerEmptySessions) => "no sessions in this directory",
        (L::Ko, K::PickerEmptySessions) => "이 디렉터리에 세션이 없습니다",
        (L::Jp, K::PickerEmptySessions) => "このディレクトリにセッションはありません",
        (L::Zh, K::PickerEmptySessions) => "此目录中没有会话",
        (L::Es, K::PickerEmptySessions) => "no hay sesiones en este directorio",

        (L::En, K::PickerEmptyArchived) => "no archived sessions in this directory",
        (L::Ko, K::PickerEmptyArchived) => "이 디렉터리에 보관된 세션이 없습니다",
        (L::Jp, K::PickerEmptyArchived) => "このディレクトリにアーカイブ済みセッションはありません",
        (L::Zh, K::PickerEmptyArchived) => "此目录中没有已归档会话",
        (L::Es, K::PickerEmptyArchived) => "no hay sesiones archivadas en este directorio",

        (L::En, K::PickerEmptySwarm) => "no swarm children; for `task` ones see the Subagents panel",
        (L::Ko, K::PickerEmptySwarm) => "스웜 하위 세션이 없습니다. `task` 하위 작업은 Subagents 패널을 확인하세요",
        (L::Jp, K::PickerEmptySwarm) => {
            "スウォーム子セッションはありません。`task` は Subagents パネルを確認してください"
        }
        (L::Zh, K::PickerEmptySwarm) => "没有集群子会话；`task` 子任务请查看 Subagents 面板",
        (L::Es, K::PickerEmptySwarm) => "no hay sesiones hijas de swarm; para `task` consulta el panel Subagents",

        (L::En, K::PickerEmptyTools) => "no tools are enabled for this session",
        (L::Ko, K::PickerEmptyTools) => "이 세션에서 활성화된 도구가 없습니다",
        (L::Jp, K::PickerEmptyTools) => "このセッションで有効なツールはありません",
        (L::Zh, K::PickerEmptyTools) => "此会话未启用任何工具",
        (L::Es, K::PickerEmptyTools) => "no hay herramientas habilitadas para esta sesión",

        (L::En, K::NoticeReconnected) => "reconnected: the server restarted and this session continues",
        (L::Ko, K::NoticeReconnected) => "다시 연결되었습니다: 서버가 재시작되어 이 세션을 이어갑니다",
        (L::Jp, K::NoticeReconnected) => "再接続しました: サーバーが再起動され、このセッションを続行します",
        (L::Zh, K::NoticeReconnected) => "已重新连接：服务器已重启，当前会话继续",
        (L::Es, K::NoticeReconnected) => "reconectado: el servidor se reinició y esta sesión continúa",

        (L::En, K::NoticeWorkCutOff) => "the work in progress stopped with the server; send a message to go on",
        (L::Ko, K::NoticeWorkCutOff) => "하던 작업은 서버와 함께 멈췄습니다. 메시지를 보내면 이어서 합니다",
        (L::Jp, K::NoticeWorkCutOff) => "進行中の作業はサーバーと共に停止しました。メッセージを送ると続行します",
        (L::Zh, K::NoticeWorkCutOff) => "进行中的工作已随服务器停止；发送消息即可继续",
        (L::Es, K::NoticeWorkCutOff) => {
            "el trabajo en curso se detuvo con el servidor; envía un mensaje para continuar"
        }

        (L::En, K::NoticeReconnectedReplaced) => {
            "reconnected: the server restarted; the session had stored nothing yet, so a new one started in the same directory"
        }
        (L::Ko, K::NoticeReconnectedReplaced) => {
            "다시 연결되었습니다: 서버가 재시작되었고 저장된 내용이 없어 같은 디렉터리에서 새 세션을 시작했습니다"
        }
        (L::Jp, K::NoticeReconnectedReplaced) => {
            "再接続しました: サーバーが再起動され保存済み内容がなかったため、同じディレクトリで新しいセッションを開始しました"
        }
        (L::Zh, K::NoticeReconnectedReplaced) => {
            "已重新连接：服务器已重启且会话尚无已保存内容，已在同一目录中启动新会话"
        }
        (L::Es, K::NoticeReconnectedReplaced) => {
            "reconectado: el servidor se reinició; la sesión no había guardado nada, así que se inició una nueva en el mismo directorio"
        }

        (L::En, K::NoticeCopied) => "asked the terminal to copy {label} ({characters} characters{extra})",
        (L::Ko, K::NoticeCopied) => "터미널에 {label} 복사를 요청했습니다 ({characters}자{extra})",
        (L::Jp, K::NoticeCopied) => "端末に{label}のコピーを要求しました ({characters}文字{extra})",
        (L::Zh, K::NoticeCopied) => "已请求终端复制{label}（{characters} 个字符{extra}）",
        (L::Es, K::NoticeCopied) => "se solicitó al terminal copiar {label} ({characters} caracteres{extra})",

        (L::En, K::CopyLabelSelection) => "the selection",
        (L::Ko, K::CopyLabelSelection) => "선택 영역",
        (L::Jp, K::CopyLabelSelection) => "選択範囲",
        (L::Zh, K::CopyLabelSelection) => "所选内容",
        (L::Es, K::CopyLabelSelection) => "la selección",

        (L::En, K::CopyLabelSessionReport) => "the session report",
        (L::Ko, K::CopyLabelSessionReport) => "세션 보고서",
        (L::Jp, K::CopyLabelSessionReport) => "セッションレポート",
        (L::Zh, K::CopyLabelSessionReport) => "会话报告",
        (L::Es, K::CopyLabelSessionReport) => "el informe de la sesión",

        (L::En, K::JobsHintCancel) => "delete cancels this terminal; the session and other jobs keep running",
        (L::Ko, K::JobsHintCancel) => "delete 키로 이 터미널을 취소합니다. 세션과 다른 작업은 계속 실행됩니다",
        (L::Jp, K::JobsHintCancel) => "delete キーでこの端末をキャンセルします。セッションと他のジョブは続行します",
        (L::Zh, K::JobsHintCancel) => "按 delete 取消此终端；会话和其他任务继续运行",
        (L::Es, K::JobsHintCancel) => "delete cancela este terminal; la sesión y otros trabajos siguen ejecutándose",

        (L::En, K::JobsHintNoCancel) => "a tool-call job cannot be cancelled from this list",
        (L::Ko, K::JobsHintNoCancel) => "도구 호출 작업은 이 목록에서 취소할 수 없습니다",
        (L::Jp, K::JobsHintNoCancel) => "ツール呼び出しジョブはこの一覧からキャンセルできません",
        (L::Zh, K::JobsHintNoCancel) => "无法从此列表中取消工具调用任务",
        (L::Es, K::JobsHintNoCancel) => "un trabajo de llamada a herramienta no puede cancelarse desde esta lista",

        (L::En, K::SkillUnusable) => "skill file not used: {path}: {reason}",
        (L::Ko, K::SkillUnusable) => "쓸 수 없는 스킬 파일: {path}: {reason}",
        (L::Jp, K::SkillUnusable) => "使えないスキルファイル: {path}: {reason}",
        (L::Zh, K::SkillUnusable) => "无法使用的技能文件：{path}：{reason}",
        (L::Es, K::SkillUnusable) => "archivo de skill no utilizado: {path}: {reason}",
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
