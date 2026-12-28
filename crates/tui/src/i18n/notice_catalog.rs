//! Five-language (`en`, `ko`, `jp`, `zh`, `es`) catalog for command notices,
//! `/context` labels, `/copy`, `/note`, `/diff`, `/commit`, `/export`, paste
//! cards, picker tags, and queue/todo hints.
//!
//! `Language::En` preserves the exact existing English wording byte for byte.

use horon_agent_tool_types::Language;

/// One localizable notice or label entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NoticeKey {
    ContextTitle,
    ContextSummaryOf,
    ContextSummaryInPlay,
    ContextNearLimit,
    ContextSystemPrompt,
    ContextTools,
    ContextDeferred,
    ContextMessages,
    ContextFree,
    ExportDone,
    CopyLabelDraft,
    CopyLabelLine,
    CopyLabelNewestCode,
    CopyLabelLastAnswer,
    CopyLabelPrevAnswer,
    CopyLabelAnswerBack,
    CopyLabelCodeBlockOf,
    CopyUnknownChoice,
    CopyDraftReplacedKey,
    CopyDraftReplacedUnbound,
    CopyNoAnswer,
    CopyNoAnswerFrom,
    CopyNoCodeBlock,
    CopyNoCodeBlockIndex,
    CopyNothingYet,
    CopyHoldsNothing,
    CopyTerminalUnsupported,
    CopyWriteFailed,
    CopyRefusalDisabled,
    CopyRefusalTmux,
    CopyRefusalScreen,
    CopyRefusalUndeclared,
    CopyExtraCutBytes,
    CopyExtraDroppedCtrl,
    CopyDetailLinesChars,
    CopyDetailChars,
    CopyDetailCodeLines,
    NoteNoSession,
    NoteDisconnectedPrune,
    NoteNoneToClean,
    NoteEmptyText,
    NoteNoneToEdit,
    NoteAdded,
    NoteUpdated,
    NoteNotAddress,
    NoteNewestMessage,
    NoteNoneToRemove,
    NoteRemoved,
    NoteSessionHasNone,
    NoteListHeader,
    NoteMissingFromTranscript,
    NotePruneNone,
    NotePruneDone,
    NotePruneUnverified,
    NoteNoMessageAtAddress,
    NoteNoMessageToNote,
    NoteAddressStartsAtOne,
    GitBranchLabel,
    GitDetachedHead,
    GitStagedTitle,
    GitUnstagedTitle,
    GitUntrackedRow,
    GitSectionNothing,
    GitSectionDiffNone,
    GitSectionMore,
    GitSectionDiffStart,
    GitSectionNoTextDiff,
    GitSectionDiffEnd,
    GitSectionTruncated,
    GitCommitReviewHeader,
    GitOnTopOf,
    GitFirstCommit,
    GitStagedExactFiles,
    GitMessageLine,
    GitUnstagedLeftAlone,
    GitNoHooks,
    GitNothingCommittedYet,
    GitIndexChangedNote,
    GitCommittedLine,
    GitCommittedFilesLine,
    GitDiffUsage,
    GitCommitUsage,
    GitDiffInvalidScope,
    GitCommitDiscarded,
    GitCommitNoReviewToCancel,
    GitCommitFlagsTakeNoText,
    GitCommitUnknownFlag,
    PasteMoreLines,
    PasteChars,
    PickerTagPinned,
    PickerTagCurrent,
    TodoPreviewMarkDone,
    TodoPreviewReopen,
    QueueEditDraftCollision,
}

/// Look up `key` in `lang`; returns `None` when not translated so callers fall
/// back to English.
pub fn lookup(lang: Language, key: NoticeKey) -> Option<&'static str> {
    use Language as L;
    use NoticeKey as K;
    let text = match (lang, key) {
        // --- Context ---
        (L::En, K::ContextTitle) => "context",
        (L::Ko, K::ContextTitle) => "컨텍스트",
        (L::Jp, K::ContextTitle) => "コンテキスト",
        (L::Zh, K::ContextTitle) => "上下文",
        (L::Es, K::ContextTitle) => "contexto",

        (L::En, K::ContextSummaryOf) => "~{used} of {window} tokens ({percent}%)",
        (L::Ko, K::ContextSummaryOf) => "전체 {window} 토큰 중 ~{used} ({percent}%)",
        (L::Jp, K::ContextSummaryOf) => "{window} トークン中 ~{used} ({percent}%)",
        (L::Zh, K::ContextSummaryOf) => "共 {window} 个 token，已用 ~{used} ({percent}%)",
        (L::Es, K::ContextSummaryOf) => "~{used} de {window} tokens ({percent}%)",

        (L::En, K::ContextSummaryInPlay) => "~{used} tokens in play",
        (L::Ko, K::ContextSummaryInPlay) => "~{used} 토큰 사용 중",
        (L::Jp, K::ContextSummaryInPlay) => "~{used} トークン使用中",
        (L::Zh, K::ContextSummaryInPlay) => "已使用 ~{used} 个 token",
        (L::Es, K::ContextSummaryInPlay) => "~{used} tokens en uso",

        (L::En, K::ContextNearLimit) => "near the limit",
        (L::Ko, K::ContextNearLimit) => "한도에 근접함",
        (L::Jp, K::ContextNearLimit) => "上限に接近",
        (L::Zh, K::ContextNearLimit) => "接近上限",
        (L::Es, K::ContextNearLimit) => "cerca del límite",

        (L::En, K::ContextSystemPrompt) => "system prompt",
        (L::Ko, K::ContextSystemPrompt) => "시스템 프롬프트",
        (L::Jp, K::ContextSystemPrompt) => "システムプロンプト",
        (L::Zh, K::ContextSystemPrompt) => "系统提示词",
        (L::Es, K::ContextSystemPrompt) => "prompt del sistema",

        (L::En, K::ContextTools) => "tools",
        (L::Ko, K::ContextTools) => "도구",
        (L::Jp, K::ContextTools) => "ツール",
        (L::Zh, K::ContextTools) => "工具",
        (L::Es, K::ContextTools) => "herramientas",

        (L::En, K::ContextDeferred) => " ({n} deferred)",
        (L::Ko, K::ContextDeferred) => " ({n}개 지연 로드)",
        (L::Jp, K::ContextDeferred) => " ({n} 件遅延)",
        (L::Zh, K::ContextDeferred) => " ({n} 个延迟加载)",
        (L::Es, K::ContextDeferred) => " ({n} diferidas)",

        (L::En, K::ContextMessages) => "messages",
        (L::Ko, K::ContextMessages) => "메시지",
        (L::Jp, K::ContextMessages) => "メッセージ",
        (L::Zh, K::ContextMessages) => "消息",
        (L::Es, K::ContextMessages) => "mensajes",

        (L::En, K::ContextFree) => "free",
        (L::Ko, K::ContextFree) => "여유",
        (L::Jp, K::ContextFree) => "空き",
        (L::Zh, K::ContextFree) => "剩余",
        (L::Es, K::ContextFree) => "libre",

        // --- Export ---
        (L::En, K::ExportDone) => "exported the transcript to {path} (HTML, opens offline)",
        (L::Ko, K::ExportDone) => "대화 기록을 {path}에 내보냈습니다 (오프라인으로 열 수 있는 HTML)",
        (L::Jp, K::ExportDone) => "会話履歴を {path} にエクスポートしました (オフラインで開ける HTML)",
        (L::Zh, K::ExportDone) => "已将对话记录导出到 {path} (可离线打开的 HTML)",
        (L::Es, K::ExportDone) => "se exportó la conversación a {path} (HTML, se abre sin conexión)",

        // --- Copy ---
        (L::En, K::CopyLabelDraft) => "the draft",
        (L::Ko, K::CopyLabelDraft) => "입력 초안",
        (L::Jp, K::CopyLabelDraft) => "入力中の下書き",
        (L::Zh, K::CopyLabelDraft) => "当前草稿",
        (L::Es, K::CopyLabelDraft) => "el borrador",

        (L::En, K::CopyLabelLine) => "the line under the cursor",
        (L::Ko, K::CopyLabelLine) => "커서 위치의 줄",
        (L::Jp, K::CopyLabelLine) => "カーソル行",
        (L::Zh, K::CopyLabelLine) => "光标所在行",
        (L::Es, K::CopyLabelLine) => "la línea bajo el cursor",

        (L::En, K::CopyLabelNewestCode) => "the newest code block",
        (L::Ko, K::CopyLabelNewestCode) => "최신 코드 블록",
        (L::Jp, K::CopyLabelNewestCode) => "最新のコードブロック",
        (L::Zh, K::CopyLabelNewestCode) => "最新代码块",
        (L::Es, K::CopyLabelNewestCode) => "el bloque de código más reciente",

        (L::En, K::CopyLabelLastAnswer) => "the last answer",
        (L::Ko, K::CopyLabelLastAnswer) => "마지막 응답",
        (L::Jp, K::CopyLabelLastAnswer) => "最新の回答",
        (L::Zh, K::CopyLabelLastAnswer) => "最新回复",
        (L::Es, K::CopyLabelLastAnswer) => "la última respuesta",

        (L::En, K::CopyLabelPrevAnswer) => "the answer before it",
        (L::Ko, K::CopyLabelPrevAnswer) => "직전 응답",
        (L::Jp, K::CopyLabelPrevAnswer) => "1つ前の回答",
        (L::Zh, K::CopyLabelPrevAnswer) => "上一条回复",
        (L::Es, K::CopyLabelPrevAnswer) => "la respuesta anterior",

        (L::En, K::CopyLabelAnswerBack) => "answer {n} back",
        (L::Ko, K::CopyLabelAnswerBack) => "{n}개 이전 응답",
        (L::Jp, K::CopyLabelAnswerBack) => "{n}つ前の回答",
        (L::Zh, K::CopyLabelAnswerBack) => "前 {n} 条回复",
        (L::Es, K::CopyLabelAnswerBack) => "respuesta {n} atrás",

        (L::En, K::CopyLabelCodeBlockOf) => "code block {n} of {name}",
        (L::Ko, K::CopyLabelCodeBlockOf) => "{name}의 코드 블록 {n}",
        (L::Jp, K::CopyLabelCodeBlockOf) => "{name} のコードブロック {n}",
        (L::Zh, K::CopyLabelCodeBlockOf) => "{name} 的代码块 {n}",
        (L::Es, K::CopyLabelCodeBlockOf) => "bloque de código {n} de {name}",

        (L::En, K::CopyUnknownChoice) => "copy: unknown choice `{other}`; try /copy, /copy last or /copy code",
        (L::Ko, K::CopyUnknownChoice) => {
            "복사: 알 수 없는 대상 `{other}`입니다. /copy, /copy last 또는 /copy code를 사용하세요"
        }
        (L::Jp, K::CopyUnknownChoice) => {
            "コピー: 不明な指定 `{other}` です。/copy、/copy last、または /copy code を使ってください"
        }
        (L::Zh, K::CopyUnknownChoice) => "复制: 未知选项 `{other}`；请使用 /copy、/copy last 或 /copy code",
        (L::Es, K::CopyUnknownChoice) => "copiar: opción desconocida `{other}`; prueba /copy, /copy last o /copy code",

        (L::En, K::CopyDraftReplacedKey) => "copy: the command line replaced the draft, so {key} copies {what}",
        (L::Ko, K::CopyDraftReplacedKey) => {
            "복사: 명령 입력으로 초안이 바뀌었습니다. {what} 복사는 {key} 키를 사용하세요"
        }
        (L::Jp, K::CopyDraftReplacedKey) => {
            "コピー: コマンド入力で下書きが置き換わりました。{what}のコピーには {key} を使ってください"
        }
        (L::Zh, K::CopyDraftReplacedKey) => "复制: 输入命令已替换草稿，请按 {key} 复制{what}",
        (L::Es, K::CopyDraftReplacedKey) => {
            "copiar: la línea de comandos reemplazó el borrador; usa {key} para copiar {what}"
        }

        (L::En, K::CopyDraftReplacedUnbound) => {
            "copy: the command line replaced the draft, and the copy key for {what} is unbound"
        }
        (L::Ko, K::CopyDraftReplacedUnbound) => {
            "복사: 명령 입력으로 초안이 바뀌었고 {what} 복사 단축키가 지정되어 있지 않습니다"
        }
        (L::Jp, K::CopyDraftReplacedUnbound) => {
            "コピー: コマンド入力で下書きが置き換わり、{what}のコピーキーも未割り当てです"
        }
        (L::Zh, K::CopyDraftReplacedUnbound) => "复制: 输入命令已替换草稿，且未绑定{what}的复制快捷键",
        (L::Es, K::CopyDraftReplacedUnbound) => {
            "copiar: la línea de comandos reemplazó el borrador y la tecla para copiar {what} no está asignada"
        }

        (L::En, K::CopyNoAnswer) => "copy: there is no answer to copy yet",
        (L::Ko, K::CopyNoAnswer) => "복사: 아직 복사할 응답이 없습니다",
        (L::Jp, K::CopyNoAnswer) => "コピー: まだコピーできる回答がありません",
        (L::Zh, K::CopyNoAnswer) => "复制: 还没有可复制的回复",
        (L::Es, K::CopyNoAnswer) => "copiar: todavía no hay respuestas para copiar",

        (L::En, K::CopyNoAnswerFrom) => "copy: there is no answer to copy from yet",
        (L::Ko, K::CopyNoAnswerFrom) => "복사: 아직 코드 블록을 복사할 응답이 없습니다",
        (L::Jp, K::CopyNoAnswerFrom) => "コピー: まだコピー元の回答がありません",
        (L::Zh, K::CopyNoAnswerFrom) => "复制: 还没有可从中复制的回复",
        (L::Es, K::CopyNoAnswerFrom) => "copiar: todavía no hay una respuesta de la cual copiar",

        (L::En, K::CopyNoCodeBlock) => "copy: {name} has no code block",
        (L::Ko, K::CopyNoCodeBlock) => "복사: {name}에 코드 블록이 없습니다",
        (L::Jp, K::CopyNoCodeBlock) => "コピー: {name} にはコードブロックがありません",
        (L::Zh, K::CopyNoCodeBlock) => "复制: {name} 中没有代码块",
        (L::Es, K::CopyNoCodeBlock) => "copiar: {name} no tiene ningún bloque de código",

        (L::En, K::CopyNoCodeBlockIndex) => "copy: {name} has no code block {n}",
        (L::Ko, K::CopyNoCodeBlockIndex) => "복사: {name}에 {n}번 코드 블록이 없습니다",
        (L::Jp, K::CopyNoCodeBlockIndex) => "コピー: {name} にはコードブロック {n} がありません",
        (L::Zh, K::CopyNoCodeBlockIndex) => "复制: {name} 中没有第 {n} 个代码块",
        (L::Es, K::CopyNoCodeBlockIndex) => "copiar: {name} no tiene el bloque de código {n}",

        (L::En, K::CopyNothingYet) => "copy: nothing to copy yet; the answers are empty",
        (L::Ko, K::CopyNothingYet) => "복사: 아직 복사할 내용이 없습니다. 응답이 비어 있습니다",
        (L::Jp, K::CopyNothingYet) => "コピー: まだコピーする内容がありません。回答が空です",
        (L::Zh, K::CopyNothingYet) => "复制: 暂无可复制内容，回复为空",
        (L::Es, K::CopyNothingYet) => "copiar: todavía no hay nada que copiar; las respuestas están vacías",

        (L::En, K::CopyHoldsNothing) => "copy: {label} holds nothing to copy",
        (L::Ko, K::CopyHoldsNothing) => "복사: {label}에 복사할 내용이 없습니다",
        (L::Jp, K::CopyHoldsNothing) => "コピー: {label} にはコピーする内容がありません",
        (L::Zh, K::CopyHoldsNothing) => "复制: {label} 中没有可复制的内容",
        (L::Es, K::CopyHoldsNothing) => "copiar: {label} no contiene nada para copiar",

        (L::En, K::CopyTerminalUnsupported) => "copy: {reason}; {label} stays on screen to select with the terminal",
        (L::Ko, K::CopyTerminalUnsupported) => {
            "복사: {reason}. {label} 내용은 화면에 남아 있으므로 터미널에서 직접 선택해 복사할 수 있습니다"
        }
        (L::Jp, K::CopyTerminalUnsupported) => {
            "コピー: {reason}。{label} は画面上に残っているため端末で選択してコピーできます"
        }
        (L::Zh, K::CopyTerminalUnsupported) => "复制: {reason}；{label} 仍显示在屏幕上，可用终端直接选择复制",
        (L::Es, K::CopyTerminalUnsupported) => {
            "copiar: {reason}; {label} permanece en pantalla para seleccionarlo en el terminal"
        }

        (L::En, K::CopyWriteFailed) => "copy: the terminal did not take the sequence: {error}",
        (L::Ko, K::CopyWriteFailed) => "복사: 터미널이 복사 시퀀스를 받지 못했습니다: {error}",
        (L::Jp, K::CopyWriteFailed) => "コピー: 端末がシーケンスを受け付けませんでした: {error}",
        (L::Zh, K::CopyWriteFailed) => "复制: 终端未接受复制序列: {error}",
        (L::Es, K::CopyWriteFailed) => "copiar: el terminal no aceptó la secuencia: {error}",

        (L::En, K::CopyRefusalDisabled) => "copying through the terminal is off (HORON_TUI_OSC52)",
        (L::Ko, K::CopyRefusalDisabled) => "터미널 복사(HORON_TUI_OSC52)가 꺼져 있습니다",
        (L::Jp, K::CopyRefusalDisabled) => "端末経由のコピー(HORON_TUI_OSC52)が無効です",
        (L::Zh, K::CopyRefusalDisabled) => "通过终端复制已关闭 (HORON_TUI_OSC52)",
        (L::Es, K::CopyRefusalDisabled) => "la copia a través del terminal está desactivada (HORON_TUI_OSC52)",

        (L::En, K::CopyRefusalTmux) => {
            "tmux passes a copy on only with `set -g set-clipboard on`; with that, start with HORON_TUI_OSC52=1"
        }
        (L::Ko, K::CopyRefusalTmux) => {
            "tmux는 `set -g set-clipboard on`일 때만 복사를 전달합니다. 켰다면 HORON_TUI_OSC52=1로 시작하세요"
        }
        (L::Jp, K::CopyRefusalTmux) => {
            "tmux は `set -g set-clipboard on` のときだけコピーを転送します。有効なら HORON_TUI_OSC52=1 で起動してください"
        }
        (L::Zh, K::CopyRefusalTmux) => {
            "tmux 只有在 `set -g set-clipboard on` 时才会转发复制;开启后请用 HORON_TUI_OSC52=1 启动"
        }
        (L::Es, K::CopyRefusalTmux) => {
            "tmux solo reenvía la copia con `set -g set-clipboard on`; si lo tienes, inicia con HORON_TUI_OSC52=1"
        }

        (L::En, K::CopyRefusalScreen) => "screen forwards no OSC 52",
        (L::Ko, K::CopyRefusalScreen) => "screen은 OSC 52를 전달하지 않습니다",
        (L::Jp, K::CopyRefusalScreen) => "screen は OSC 52 を転送しません",
        (L::Zh, K::CopyRefusalScreen) => "screen 不会转发 OSC 52",
        (L::Es, K::CopyRefusalScreen) => "screen no reenvía OSC 52",

        (L::En, K::CopyRefusalUndeclared) => "this terminal has not declared OSC 52 support",
        (L::Ko, K::CopyRefusalUndeclared) => "이 터미널은 OSC 52 지원을 선언하지 않았습니다",
        (L::Jp, K::CopyRefusalUndeclared) => "この端末は OSC 52 対応を宣言していません",
        (L::Zh, K::CopyRefusalUndeclared) => "当前终端未声明支持 OSC 52",
        (L::Es, K::CopyRefusalUndeclared) => "este terminal no ha declarado soporte para OSC 52",

        (L::En, K::CopyExtraCutBytes) => ", cut from {bytes} bytes",
        (L::Ko, K::CopyExtraCutBytes) => ", {bytes}바이트에서 잘림",
        (L::Jp, K::CopyExtraCutBytes) => "（{bytes} バイトから切り詰め）",
        (L::Zh, K::CopyExtraCutBytes) => "，从 {bytes} 字节截断",
        (L::Es, K::CopyExtraCutBytes) => ", recortado desde {bytes} bytes",

        (L::En, K::CopyExtraDroppedCtrl) => ", {n} control characters left out",
        (L::Ko, K::CopyExtraDroppedCtrl) => ", 제어 문자 {n}개 제외",
        (L::Jp, K::CopyExtraDroppedCtrl) => "（制御文字 {n} 件を除外）",
        (L::Zh, K::CopyExtraDroppedCtrl) => "，已移除 {n} 个控制字符",
        (L::Es, K::CopyExtraDroppedCtrl) => ", se omitieron {n} caracteres de control",

        (L::En, K::CopyDetailLinesChars) => "{lines} lines · {chars} characters",
        (L::Ko, K::CopyDetailLinesChars) => "{lines}줄 · {chars}자",
        (L::Jp, K::CopyDetailLinesChars) => "{lines}行 · {chars}文字",
        (L::Zh, K::CopyDetailLinesChars) => "{lines} 行 · {chars} 字符",
        (L::Es, K::CopyDetailLinesChars) => "{lines} líneas · {chars} caracteres",

        (L::En, K::CopyDetailChars) => "{chars} characters",
        (L::Ko, K::CopyDetailChars) => "{chars}자",
        (L::Jp, K::CopyDetailChars) => "{chars}文字",
        (L::Zh, K::CopyDetailChars) => "{chars} 字符",
        (L::Es, K::CopyDetailChars) => "{chars} caracteres",

        (L::En, K::CopyDetailCodeLines) => "{lang} · {lines} lines",
        (L::Ko, K::CopyDetailCodeLines) => "{lang} · {lines}줄",
        (L::Jp, K::CopyDetailCodeLines) => "{lang} · {lines}行",
        (L::Zh, K::CopyDetailCodeLines) => "{lang} · {lines} 行",
        (L::Es, K::CopyDetailCodeLines) => "{lang} · {lines} líneas",

        // --- Notes ---
        (L::En, K::NoteNoSession) => "notes: not attached to a session, so there is nothing to note",
        (L::Ko, K::NoteNoSession) => "메모: 연결된 세션이 없어 메모를 남길 수 없습니다",
        (L::Jp, K::NoteNoSession) => "メモ: セッションに接続していないためメモを付けられません",
        (L::Zh, K::NoteNoSession) => "笔记: 未连接到会话，无法添加笔记",
        (L::Es, K::NoteNoSession) => "notas: no hay ninguna sesión conectada para anotar",

        (L::En, K::NoteDisconnectedPrune) => "notes: the connection is gone; cleanup needs the harness",
        (L::Ko, K::NoteDisconnectedPrune) => "메모: 연결이 끊겨 정리하려면 데몬 연결이 필요합니다",
        (L::Jp, K::NoteDisconnectedPrune) => "メモ: 接続が切れています。整理にはハーネス接続が必要です",
        (L::Zh, K::NoteDisconnectedPrune) => "笔记: 连接已断开，清理需要连接到后台服务",
        (L::Es, K::NoteDisconnectedPrune) => "notas: se perdió la conexión; la limpieza requiere el servicio",

        (L::En, K::NoteNoneToClean) => "notes: there are none to clean up",
        (L::Ko, K::NoteNoneToClean) => "메모: 정리할 메모가 없습니다",
        (L::Jp, K::NoteNoneToClean) => "メモ: 整理対象のメモはありません",
        (L::Zh, K::NoteNoneToClean) => "笔记: 没有可清理的笔记",
        (L::Es, K::NoteNoneToClean) => "notas: no hay ninguna para limpiar",

        (L::En, K::NoteEmptyText) => "notes: the note for {address} has no text; /note add {address} <text>",
        (L::Ko, K::NoteEmptyText) => "메모: {address}의 메모 내용이 비어 있습니다. /note add {address} <내용>",
        (L::Jp, K::NoteEmptyText) => "メモ: {address} のメモが空です。/note add {address} <内容>",
        (L::Zh, K::NoteEmptyText) => "笔记: {address} 的笔记内容为空；请使用 /note add {address} <内容>",
        (L::Es, K::NoteEmptyText) => "notas: la nota de {address} no tiene texto; /note add {address} <texto>",

        (L::En, K::NoteNoneToEdit) => "notes: {address} has no note to edit; /note add {address} <text> adds one",
        (L::Ko, K::NoteNoneToEdit) => {
            "메모: {address}에 수정할 메모가 없습니다. /note add {address} <내용>으로 추가하세요"
        }
        (L::Jp, K::NoteNoneToEdit) => {
            "メモ: {address} に編集するメモがありません。/note add {address} <内容> で追加できます"
        }
        (L::Zh, K::NoteNoneToEdit) => "笔记: {address} 没有可编辑的笔记；使用 /note add {address} <内容> 添加",
        (L::Es, K::NoteNoneToEdit) => {
            "notas: {address} no tiene nota para editar; /note add {address} <texto> añade una"
        }

        (L::En, K::NoteAdded) => "note added on {address}",
        (L::Ko, K::NoteAdded) => "{address}에 메모를 추가했습니다",
        (L::Jp, K::NoteAdded) => "{address} にメモを追加しました",
        (L::Zh, K::NoteAdded) => "已在 {address} 添加笔记",
        (L::Es, K::NoteAdded) => "nota añadida en {address}",

        (L::En, K::NoteUpdated) => "note updated on {address}",
        (L::Ko, K::NoteUpdated) => "{address}의 메모를 수정했습니다",
        (L::Jp, K::NoteUpdated) => "{address} のメモを更新しました",
        (L::Zh, K::NoteUpdated) => "已更新 {address} 的笔记",
        (L::Es, K::NoteUpdated) => "nota actualizada en {address}",

        (L::En, K::NoteNotAddress) => "notes: `{word}` is not a message address; use u1, a1 and so on",
        (L::Ko, K::NoteNotAddress) => "메모: `{word}`은(는) 메시지 주소가 아닙니다. u1, a1 형식을 사용하세요",
        (L::Jp, K::NoteNotAddress) => "メモ: `{word}` はメッセージ番号ではありません。u1、a1 の形式で指定してください",
        (L::Zh, K::NoteNotAddress) => "笔记: `{word}` 不是消息编号；请使用 u1、a1 等格式",
        (L::Es, K::NoteNotAddress) => "notas: `{word}` no es una dirección de mensaje; usa u1, a1, etc.",

        (L::En, K::NoteNewestMessage) => "the newest message",
        (L::Ko, K::NoteNewestMessage) => "가장 최근 메시지",
        (L::Jp, K::NoteNewestMessage) => "最新のメッセージ",
        (L::Zh, K::NoteNewestMessage) => "最新消息",
        (L::Es, K::NoteNewestMessage) => "el mensaje más reciente",

        (L::En, K::NoteNoneToRemove) => "notes: {named} has no note to remove",
        (L::Ko, K::NoteNoneToRemove) => "메모: {named}에 삭제할 메모가 없습니다",
        (L::Jp, K::NoteNoneToRemove) => "メモ: {named} に削除するメモはありません",
        (L::Zh, K::NoteNoneToRemove) => "笔记: {named} 没有可删除的笔记",
        (L::Es, K::NoteNoneToRemove) => "notas: {named} no tiene nota para eliminar",

        (L::En, K::NoteRemoved) => "note removed from {named}",
        (L::Ko, K::NoteRemoved) => "{named}의 메모를 삭제했습니다",
        (L::Jp, K::NoteRemoved) => "{named} のメモを削除しました",
        (L::Zh, K::NoteRemoved) => "已删除 {named} 的笔记",
        (L::Es, K::NoteRemoved) => "nota eliminada de {named}",

        (L::En, K::NoteSessionHasNone) => "notes: this session has none; /note add <text> notes the newest message",
        (L::Ko, K::NoteSessionHasNone) => {
            "메모: 이 세션에 메모가 없습니다. /note add <내용>으로 최근 메시지에 남길 수 있습니다"
        }
        (L::Jp, K::NoteSessionHasNone) => {
            "メモ: このセッションにメモはありません。/note add <内容> で最新メッセージに付けられます"
        }
        (L::Zh, K::NoteSessionHasNone) => "笔记: 当前会话没有笔记；使用 /note add <内容> 为最新消息添加",
        (L::Es, K::NoteSessionHasNone) => {
            "notas: esta sesión no tiene ninguna; /note add <texto> anota el mensaje más reciente"
        }

        (L::En, K::NoteListHeader) => "notes in this session ({n}):",
        (L::Ko, K::NoteListHeader) => "이 세션의 메모 ({n}개):",
        (L::Jp, K::NoteListHeader) => "このセッションのメモ ({n}件):",
        (L::Zh, K::NoteListHeader) => "当前会话的笔记 ({n} 条):",
        (L::Es, K::NoteListHeader) => "notas en esta sesión ({n}):",

        (L::En, K::NoteMissingFromTranscript) => "(message not in this transcript)",
        (L::Ko, K::NoteMissingFromTranscript) => "(현재 대화 화면에 없는 메시지)",
        (L::Jp, K::NoteMissingFromTranscript) => "(この履歴にはないメッセージ)",
        (L::Zh, K::NoteMissingFromTranscript) => "(消息不在当前对话记录中)",
        (L::Es, K::NoteMissingFromTranscript) => "(mensaje no presente en esta transcripción)",

        (L::En, K::NotePruneNone) => "notes: no deleted session held a note",
        (L::Ko, K::NotePruneNone) => "메모: 삭제된 세션에 남아 있던 메모가 없습니다",
        (L::Jp, K::NotePruneNone) => "メモ: 削除済みセッションに残ったメモはありません",
        (L::Zh, K::NotePruneNone) => "笔记: 已删除的会话中没有残留笔记",
        (L::Es, K::NotePruneNone) => "notas: ninguna sesión eliminada tenía notas",

        (L::En, K::NotePruneDone) => {
            "note cleanup: removed {notes} note(s) of {sessions} session(s) the harness no longer stores"
        }
        (L::Ko, K::NotePruneDone) => "메모 정리: 데몬에 더 이상 없는 {sessions}개 세션의 메모 {notes}개를 삭제했습니다",
        (L::Jp, K::NotePruneDone) => {
            "メモ整理: ハーネスに存在しない {sessions} セッションのメモ {notes} 件を削除しました"
        }
        (L::Zh, K::NotePruneDone) => "笔记清理: 已移除后台不再保存的 {sessions} 个会话中的 {notes} 条笔记",
        (L::Es, K::NotePruneDone) => {
            "limpieza de notas: se eliminaron {notes} nota(s) de {sessions} sesión(es) que ya no existen"
        }

        (L::En, K::NotePruneUnverified) => "notes: {n} noted session(s) could not be checked and kept their notes",
        (L::Ko, K::NotePruneUnverified) => "메모: {n}개 세션의 존재 여부를 확인하지 못해 메모를 유지했습니다",
        (L::Jp, K::NotePruneUnverified) => "メモ: {n} セッションを確認できなかったためメモを保持しました",
        (L::Zh, K::NotePruneUnverified) => "笔记: 有 {n} 个带笔记的会话未能核验，已保留其笔记",
        (L::Es, K::NotePruneUnverified) => "notas: no se pudieron comprobar {n} sesión(es) y se conservaron sus notas",

        (L::En, K::NoteNoMessageAtAddress) => "notes: this session has no message {address}",
        (L::Ko, K::NoteNoMessageAtAddress) => "메모: 이 세션에 {address} 메시지가 없습니다",
        (L::Jp, K::NoteNoMessageAtAddress) => "メモ: このセッションにメッセージ {address} はありません",
        (L::Zh, K::NoteNoMessageAtAddress) => "笔记: 当前会话没有消息 {address}",
        (L::Es, K::NoteNoMessageAtAddress) => "notas: esta sesión no tiene el mensaje {address}",

        (L::En, K::NoteNoMessageToNote) => "notes: this session has no user or assistant message to note",
        (L::Ko, K::NoteNoMessageToNote) => "메모: 이 세션에 메모를 남길 사용자 또는 어시스턴트 메시지가 없습니다",
        (L::Jp, K::NoteNoMessageToNote) => "メモ: このセッションにはメモを付けるメッセージがありません",
        (L::Zh, K::NoteNoMessageToNote) => "笔记: 当前会话没有可添加笔记的用户或助手消息",
        (L::Es, K::NoteNoMessageToNote) => "notas: esta sesión no tiene mensajes para anotar",

        (L::En, K::NoteAddressStartsAtOne) => "notes: `{word}` is not a message address; messages start at 1",
        (L::Ko, K::NoteAddressStartsAtOne) => "메모: `{word}`은(는) 메시지 주소가 아닙니다. 메시지는 1부터 시작합니다",
        (L::Jp, K::NoteAddressStartsAtOne) => "メモ: `{word}` はメッセージ番号ではありません。番号は 1 から始まります",
        (L::Zh, K::NoteAddressStartsAtOne) => "笔记: `{word}` 不是有效的消息编号；编号从 1 开始",
        (L::Es, K::NoteAddressStartsAtOne) => "notas: `{word}` no es una dirección de mensaje; comienzan en 1",

        // --- Git review (/diff, /commit) ---
        (L::En, K::GitBranchLabel) => "branch {name}",
        (L::Ko, K::GitBranchLabel) => "브랜치 {name}",
        (L::Jp, K::GitBranchLabel) => "ブランチ {name}",
        (L::Zh, K::GitBranchLabel) => "分支 {name}",
        (L::Es, K::GitBranchLabel) => "rama {name}",

        (L::En, K::GitDetachedHead) => "detached HEAD",
        (L::Ko, K::GitDetachedHead) => "분리된 HEAD",
        (L::Jp, K::GitDetachedHead) => "切り離された HEAD",
        (L::Zh, K::GitDetachedHead) => "分离 HEAD",
        (L::Es, K::GitDetachedHead) => "HEAD separado",

        (L::En, K::GitStagedTitle) => "staged (what /commit would include)",
        (L::Ko, K::GitStagedTitle) => "스테이징됨 (/commit에 포함될 변경)",
        (L::Jp, K::GitStagedTitle) => "ステージ済み (/commit に含まれる変更)",
        (L::Zh, K::GitStagedTitle) => "已暂存 (/commit 将包含的更改)",
        (L::Es, K::GitStagedTitle) => "preparado (lo que incluirá /commit)",

        (L::En, K::GitUnstagedTitle) => "unstaged (left alone by /commit)",
        (L::Ko, K::GitUnstagedTitle) => "미스테이징 (/commit에서 제외됨)",
        (L::Jp, K::GitUnstagedTitle) => "未ステージ (/commit に含まれない変更)",
        (L::Zh, K::GitUnstagedTitle) => "未暂存 (/commit 不会包含)",
        (L::Es, K::GitUnstagedTitle) => "sin preparar (/commit no lo toca)",

        (L::En, K::GitUntrackedRow) => "untracked, in neither diff ({n}): {paths}",
        (L::Ko, K::GitUntrackedRow) => "추적되지 않음, 위 diff에 미포함 ({n}): {paths}",
        (L::Jp, K::GitUntrackedRow) => "未追跡、どちらの diff にも未含有 ({n}): {paths}",
        (L::Zh, K::GitUntrackedRow) => "未跟踪，不在上述 diff 中 ({n}): {paths}",
        (L::Es, K::GitUntrackedRow) => "sin seguimiento, fuera de ambos diff ({n}): {paths}",

        (L::En, K::GitSectionNothing) => "  nothing",
        (L::Ko, K::GitSectionNothing) => "  변경 없음",
        (L::Jp, K::GitSectionNothing) => "  変更なし",
        (L::Zh, K::GitSectionNothing) => "  无更改",
        (L::Es, K::GitSectionNothing) => "  sin cambios",

        (L::En, K::GitSectionDiffNone) => "--- {name} diff: none ---",
        (L::Ko, K::GitSectionDiffNone) => "--- {name} diff: 없음 ---",
        (L::Jp, K::GitSectionDiffNone) => "--- {name} diff: なし ---",
        (L::Zh, K::GitSectionDiffNone) => "--- {name} diff: 无 ---",
        (L::Es, K::GitSectionDiffNone) => "--- {name} diff: ninguno ---",

        (L::En, K::GitSectionMore) => "  … {n} more",
        (L::Ko, K::GitSectionMore) => "  … 외 {n}개",
        (L::Jp, K::GitSectionMore) => "  … 他 {n} 件",
        (L::Zh, K::GitSectionMore) => "  … 其余 {n} 项",
        (L::Es, K::GitSectionMore) => "  … {n} más",

        (L::En, K::GitSectionDiffStart) => "--- {name} diff ---",
        (L::Ko, K::GitSectionDiffStart) => "--- {name} diff ---",
        (L::Jp, K::GitSectionDiffStart) => "--- {name} diff ---",
        (L::Zh, K::GitSectionDiffStart) => "--- {name} diff ---",
        (L::Es, K::GitSectionDiffStart) => "--- {name} diff ---",

        (L::En, K::GitSectionNoTextDiff) => "  (no text diff; the change is binary or only a mode)",
        (L::Ko, K::GitSectionNoTextDiff) => "  (텍스트 diff 없음: 바이너리 파일이거나 권한만 바뀜)",
        (L::Jp, K::GitSectionNoTextDiff) => "  (テキスト差分なし: バイナリまたは権限変更のみ)",
        (L::Zh, K::GitSectionNoTextDiff) => "  (无文本 diff：二进制文件或仅权限变更)",
        (L::Es, K::GitSectionNoTextDiff) => "  (sin diff de texto; el cambio es binario o solo de permisos)",

        (L::En, K::GitSectionDiffEnd) => "--- end of {name} diff ---",
        (L::Ko, K::GitSectionDiffEnd) => "--- {name} diff 끝 ---",
        (L::Jp, K::GitSectionDiffEnd) => "--- {name} diff 終了 ---",
        (L::Zh, K::GitSectionDiffEnd) => "--- {name} diff 结束 ---",
        (L::Es, K::GitSectionDiffEnd) => "--- fin de {name} diff ---",

        (L::En, K::GitSectionTruncated) => "  (the diff is longer than this pane keeps; read it with git locally)",
        (L::Ko, K::GitSectionTruncated) => {
            "  (diff가 화면 보관 한도를 넘어 잘렸습니다. 로컬에서 git으로 전체를 확인하세요)"
        }
        (L::Jp, K::GitSectionTruncated) => {
            "  (diff が画面の上限を超えたため省略されました。ローカルの git で確認してください)"
        }
        (L::Zh, K::GitSectionTruncated) => "  (diff 超出面板保留上限，请在本地使用 git 查看完整内容)",
        (L::Es, K::GitSectionTruncated) => "  (el diff supera el límite del panel; léelo localmente con git)",

        (L::En, K::GitCommitReviewHeader) => "commit review {id} · tree {tree} · {root} · branch {branch}",
        (L::Ko, K::GitCommitReviewHeader) => "커밋 검토 {id} · tree {tree} · {root} · 브랜치 {branch}",
        (L::Jp, K::GitCommitReviewHeader) => "コミット確認 {id} · tree {tree} · {root} · ブランチ {branch}",
        (L::Zh, K::GitCommitReviewHeader) => "提交预览 {id} · tree {tree} · {root} · 分支 {branch}",
        (L::Es, K::GitCommitReviewHeader) => "revisión de commit {id} · tree {tree} · {root} · rama {branch}",

        (L::En, K::GitOnTopOf) => " on top of {head}",
        (L::Ko, K::GitOnTopOf) => " (기준 커밋: {head})",
        (L::Jp, K::GitOnTopOf) => " ({head} の上)",
        (L::Zh, K::GitOnTopOf) => " (基于 {head})",
        (L::Es, K::GitOnTopOf) => " sobre {head}",

        (L::En, K::GitFirstCommit) => " as the first commit",
        (L::Ko, K::GitFirstCommit) => " (첫 번째 커밋)",
        (L::Jp, K::GitFirstCommit) => " (初回コミット)",
        (L::Zh, K::GitFirstCommit) => " (首次提交)",
        (L::Es, K::GitFirstCommit) => " como primer commit",

        (L::En, K::GitStagedExactFiles) => "staged, exactly these {n} file(s){tail}:",
        (L::Ko, K::GitStagedExactFiles) => "스테이징된 정확히 {n}개 파일{tail}:",
        (L::Jp, K::GitStagedExactFiles) => "ステージ済みの {n} ファイル{tail}:",
        (L::Zh, K::GitStagedExactFiles) => "已暂存的精确 {n} 个文件{tail}:",
        (L::Es, K::GitStagedExactFiles) => "preparados, exactamente {n} archivo(s){tail}:",

        (L::En, K::GitMessageLine) => "message: {msg}",
        (L::Ko, K::GitMessageLine) => "메시지: {msg}",
        (L::Jp, K::GitMessageLine) => "メッセージ: {msg}",
        (L::Zh, K::GitMessageLine) => "提交说明: {msg}",
        (L::Es, K::GitMessageLine) => "mensaje: {msg}",

        (L::En, K::GitUnstagedLeftAlone) => "unstaged changes are not in this commit and are left alone.",
        (L::Ko, K::GitUnstagedLeftAlone) => "스테이징되지 않은 변경은 이번 커밋에 포함되지 않고 그대로 남습니다.",
        (L::Jp, K::GitUnstagedLeftAlone) => "未ステージの変更はこのコミットに含まれずそのまま残ります。",
        (L::Zh, K::GitUnstagedLeftAlone) => "未暂存的更改不会包含在本次提交中，将保持原样。",
        (L::Es, K::GitUnstagedLeftAlone) => "los cambios sin preparar no entran en este commit y quedan intactos.",

        (L::En, K::GitNoHooks) => {
            "repository hooks are not run: this commit is written from the tree above with git plumbing."
        }
        (L::Ko, K::GitNoHooks) => {
            "저장소 훅은 실행되지 않습니다. 위 tree를 기준으로 git 저수준 명령으로 커밋을 기록합니다."
        }
        (L::Jp, K::GitNoHooks) => {
            "リポジトリフックは実行されません。上の tree から git plumbing で直接コミットします。"
        }
        (L::Zh, K::GitNoHooks) => "不会运行仓库 hooks：将直接通过 git 底层命令从上述 tree 写入提交。",
        (L::Es, K::GitNoHooks) => {
            "no se ejecutan hooks del repositorio: este commit se escribe desde el árbol superior con git plumbing."
        }

        (L::En, K::GitNothingCommittedYet) => {
            "nothing was committed yet. `/commit --yes` commits exactly these files; `/commit --cancel` discards the review."
        }
        (L::Ko, K::GitNothingCommittedYet) => {
            "아직 커밋되지 않았습니다. `/commit --yes`로 이 파일들을 커밋하거나 `/commit --cancel`로 검토를 취소하세요."
        }
        (L::Jp, K::GitNothingCommittedYet) => {
            "まだコミットされていません。`/commit --yes` で確定、`/commit --cancel` で取り消します。"
        }
        (L::Zh, K::GitNothingCommittedYet) => {
            "尚未提交。运行 `/commit --yes` 提交这些文件，或运行 `/commit --cancel` 放弃预览。"
        }
        (L::Es, K::GitNothingCommittedYet) => {
            "todavía no se ha hecho el commit. `/commit --yes` confirma exactamente estos archivos; `/commit --cancel` descarta la revisión."
        }

        (L::En, K::GitIndexChangedNote) => {
            "if the index, HEAD or the branch changes first, the commit refuses; `/commit <message>` reviews the new set."
        }
        (L::Ko, K::GitIndexChangedNote) => {
            "그사이 index, HEAD 또는 브랜치가 바뀌면 커밋이 거부됩니다. `/commit <메시지>`로 다시 검토하세요."
        }
        (L::Jp, K::GitIndexChangedNote) => {
            "先に index、HEAD、またはブランチが変わるとコミットは拒否されます。`/commit <message>` で再確認してください。"
        }
        (L::Zh, K::GitIndexChangedNote) => {
            "若 index、HEAD 或分支先发生变化，提交将被拒绝；请运行 `/commit <message>` 重新预览。"
        }
        (L::Es, K::GitIndexChangedNote) => {
            "si el índice, HEAD o la rama cambian antes, el commit se rechaza; `/commit <message>` revisa el nuevo conjunto."
        }

        (L::En, K::GitCommittedLine) => "committed {id} on {branch}: {subject}",
        (L::Ko, K::GitCommittedLine) => "{branch}에 {id} 커밋 완료: {subject}",
        (L::Jp, K::GitCommittedLine) => "{branch} に {id} をコミットしました: {subject}",
        (L::Zh, K::GitCommittedLine) => "已在 {branch} 提交 {id}: {subject}",
        (L::Es, K::GitCommittedLine) => "commit {id} en {branch}: {subject}",

        (L::En, K::GitCommittedFilesLine) => "  {n} file(s), as reviewed; not pushed, because this client never pushes",
        (L::Ko, K::GitCommittedFilesLine) => {
            "  검토한 {n}개 파일을 커밋했습니다. 이 클라이언트는 자동으로 push하지 않습니다"
        }
        (L::Jp, K::GitCommittedFilesLine) => {
            "  確認済みの {n} ファイルをコミットしました。このクライアントは push しません"
        }
        (L::Zh, K::GitCommittedFilesLine) => "  已按预览提交 {n} 个文件；此客户端不会自动 push",
        (L::Es, K::GitCommittedFilesLine) => {
            "  {n} archivo(s), tal como se revisaron; sin push, porque este cliente nunca hace push"
        }

        (L::En, K::GitDiffUsage) => {
            "`/diff` shows both sides, `/diff staged` the index and `/diff unstaged` the working tree"
        }
        (L::Ko, K::GitDiffUsage) => {
            "`/diff`는 전체, `/diff staged`는 스테이징 영역, `/diff unstaged`는 작업 트리 변경을 보여줍니다"
        }
        (L::Jp, K::GitDiffUsage) => {
            "`/diff` は両方、`/diff staged` はステージ済み、`/diff unstaged` は作業ツリーを表示します"
        }
        (L::Zh, K::GitDiffUsage) => "`/diff` 显示全部，`/diff staged` 显示暂存区，`/diff unstaged` 显示工作区",
        (L::Es, K::GitDiffUsage) => {
            "`/diff` muestra ambos lados, `/diff staged` el índice y `/diff unstaged` el árbol de trabajo"
        }

        (L::En, K::GitCommitUsage) => {
            "`/commit <message>` previews the staged set with that message, `/commit --yes` commits exactly it, `/commit --cancel` discards the review"
        }
        (L::Ko, K::GitCommitUsage) => {
            "`/commit <메시지>`로 스테이징된 변경을 미리 보고, `/commit --yes`로 커밋하거나 `/commit --cancel`로 취소합니다"
        }
        (L::Jp, K::GitCommitUsage) => {
            "`/commit <message>` でステージ内容をプレビューし、`/commit --yes` で確定、`/commit --cancel` で取り消します"
        }
        (L::Zh, K::GitCommitUsage) => {
            "`/commit <message>` 预览已暂存更改，`/commit --yes` 执行提交，`/commit --cancel` 放弃预览"
        }
        (L::Es, K::GitCommitUsage) => {
            "`/commit <message>` previsualiza lo preparado con ese mensaje, `/commit --yes` lo confirma y `/commit --cancel` descarta la revisión"
        }

        (L::En, K::GitDiffInvalidScope) => "diff: `{scope}` is not a scope; {usage}",
        (L::Ko, K::GitDiffInvalidScope) => "diff: `{scope}`은(는) 올바른 범위가 아닙니다. {usage}",
        (L::Jp, K::GitDiffInvalidScope) => "diff: `{scope}` は有効な範囲ではありません。{usage}",
        (L::Zh, K::GitDiffInvalidScope) => "diff: `{scope}` 不是有效范围；{usage}",
        (L::Es, K::GitDiffInvalidScope) => "diff: `{scope}` no es un ámbito válido; {usage}",

        (L::En, K::GitCommitDiscarded) => "commit: the review was discarded; nothing was committed",
        (L::Ko, K::GitCommitDiscarded) => "commit: 커밋 검토를 취소했습니다. 커밋된 내용은 없습니다",
        (L::Jp, K::GitCommitDiscarded) => "commit: レビューを取り消しました。コミットは行われていません",
        (L::Zh, K::GitCommitDiscarded) => "commit: 已放弃提交预览，未创建提交",
        (L::Es, K::GitCommitDiscarded) => "commit: se descartó la revisión; no se hizo ningún commit",

        (L::En, K::GitCommitNoReviewToCancel) => "commit: no review is open, so there is nothing to cancel",
        (L::Ko, K::GitCommitNoReviewToCancel) => "commit: 열려 있는 커밋 검토가 없어 취소할 항목이 없습니다",
        (L::Jp, K::GitCommitNoReviewToCancel) => "commit: 開いているレビューがないため取り消すものがありません",
        (L::Zh, K::GitCommitNoReviewToCancel) => "commit: 当前没有打开的提交预览可取消",
        (L::Es, K::GitCommitNoReviewToCancel) => "commit: no hay ninguna revisión abierta que cancelar",

        (L::En, K::GitCommitFlagsTakeNoText) => "commit: `--yes` and `--cancel` take no text; {usage}",
        (L::Ko, K::GitCommitFlagsTakeNoText) => {
            "commit: `--yes`와 `--cancel` 뒤에는 텍스트를 붙일 수 없습니다. {usage}"
        }
        (L::Jp, K::GitCommitFlagsTakeNoText) => "commit: `--yes` と `--cancel` にテキストは付けられません。{usage}",
        (L::Zh, K::GitCommitFlagsTakeNoText) => "commit: `--yes` 和 `--cancel` 后不能附带文本；{usage}",
        (L::Es, K::GitCommitFlagsTakeNoText) => "commit: `--yes` y `--cancel` no admiten texto; {usage}",

        (L::En, K::GitCommitUnknownFlag) => "commit: `{flag}` is not a flag; {usage}",
        (L::Ko, K::GitCommitUnknownFlag) => "commit: `{flag}`은(는) 지원하지 않는 옵션입니다. {usage}",
        (L::Jp, K::GitCommitUnknownFlag) => "commit: `{flag}` は無効なフラグです。{usage}",
        (L::Zh, K::GitCommitUnknownFlag) => "commit: `{flag}` 不是有效选项；{usage}",
        (L::Es, K::GitCommitUnknownFlag) => "commit: `{flag}` no es una opción válida; {usage}",

        // --- Paste card, Picker tags, Todo preview, Queue ---
        (L::En, K::PasteMoreLines) => "+{n} lines",
        (L::Ko, K::PasteMoreLines) => "+{n}줄",
        (L::Jp, K::PasteMoreLines) => "+{n}行",
        (L::Zh, K::PasteMoreLines) => "+{n} 行",
        (L::Es, K::PasteMoreLines) => "+{n} líneas",

        (L::En, K::PasteChars) => "{n} chars",
        (L::Ko, K::PasteChars) => "{n}자",
        (L::Jp, K::PasteChars) => "{n}文字",
        (L::Zh, K::PasteChars) => "{n} 字符",
        (L::Es, K::PasteChars) => "{n} car.",

        (L::En, K::PickerTagPinned) => " (pinned)",
        (L::Ko, K::PickerTagPinned) => " (고정됨)",
        (L::Jp, K::PickerTagPinned) => " (固定)",
        (L::Zh, K::PickerTagPinned) => " (已置顶)",
        (L::Es, K::PickerTagPinned) => " (fijada)",

        (L::En, K::PickerTagCurrent) => " (current)",
        (L::Ko, K::PickerTagCurrent) => " (현재)",
        (L::Jp, K::PickerTagCurrent) => " (現在)",
        (L::Zh, K::PickerTagCurrent) => " (当前)",
        (L::Es, K::PickerTagCurrent) => " (actual)",

        (L::En, K::TodoPreviewMarkDone) => "enter marks this item done",
        (L::Ko, K::TodoPreviewMarkDone) => "enter로 이 항목을 완료로 표시합니다",
        (L::Jp, K::TodoPreviewMarkDone) => "enter でこの項目を完了にします",
        (L::Zh, K::TodoPreviewMarkDone) => "按 enter 将此项标记为已完成",
        (L::Es, K::TodoPreviewMarkDone) => "enter marca este elemento como completado",

        (L::En, K::TodoPreviewReopen) => "enter reopens this item",
        (L::Ko, K::TodoPreviewReopen) => "enter로 이 항목을 다시 엽니다",
        (L::Jp, K::TodoPreviewReopen) => "enter でこの項目を再開します",
        (L::Zh, K::TodoPreviewReopen) => "按 enter 重新打开此项",
        (L::Es, K::TodoPreviewReopen) => "enter vuelve a abrir este elemento",

        (L::En, K::QueueEditDraftCollision) => {
            "the editor already holds a draft; send or clear it before editing the queue"
        }
        (L::Ko, K::QueueEditDraftCollision) => {
            "입력창에 작성 중인 초안이 있습니다. 대기열을 편집하기 전에 먼저 보내거나 비워 주세요"
        }
        (L::Jp, K::QueueEditDraftCollision) => {
            "入力欄に下書きがあります。キューを編集する前に送信するか消去してください"
        }
        (L::Zh, K::QueueEditDraftCollision) => "输入框中已有草稿；编辑队列前请先发送或清空",
        (L::Es, K::QueueEditDraftCollision) => {
            "el editor ya tiene un borrador; envíalo o bórralo antes de editar la cola"
        }
    };
    Some(text)
}
