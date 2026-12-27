//! Five-language (`en`, `ko`, `jp`, `zh`, `es`) catalog for `/session`
//! overlay details, `/diff` & `/commit` refusals, and remaining runtime/editor
//! notices (`/update`, attachments, packages, steering, voice/live hints).
//!
//! `Language::En` preserves the exact existing English wording byte for byte.

use horon_agent_tool_types::Language;

use crate::git_review::{REVIEW_FILES, Refusal};
use crate::i18n::action_catalog::{self, ActionKey};
use crate::sdk_bridge::{
    McpReport, SessionFileStatus, SessionInfoReport, SessionListingInfo, SessionMessagesInfo, SessionUsageInfo,
};

/// One localizable session-panel, git-refusal, or runtime notice string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionKey {
    // --- /session overlay ---
    SessionId,
    SessionFile,
    SessionFileRemote,
    SessionFileNotYetWritten,
    SessionTitle,
    SessionTitleNotListed,
    SessionTitleListError,
    SessionFolder,
    SessionStatus,
    SessionServer,
    SessionProviderHeader,
    SessionProviderName,
    SessionProviderModel,
    SessionProviderServedBy,
    SessionProviderEffort,
    SessionProviderCredential,
    SessionMessagesHeader,
    SessionMessagesUser,
    SessionMessagesAssistant,
    SessionMessagesToolCalls,
    SessionMessagesTotal,
    SessionMessagesError,
    SessionTokensHeader,
    SessionTokensError,

    // --- /diff & /commit refusals ---
    GitRefusalRemoteSession,
    GitRefusalUnknownWorkspace,
    GitRefusalNotARepository,
    GitRefusalNothingStaged,
    GitRefusalTooManyFiles,
    GitRefusalTooLarge,
    GitRefusalReviewOpen,
    GitRefusalNoReview,
    GitRefusalDetached,
    GitRefusalNotABranch,
    GitRefusalHooked,
    GitRefusalStale,

    // --- attachments, packages, /update, steering, queue, voice/live ---
    ImageCapReached,
    PasteCapReached,
    PackageExpandedEmpty,
    PackageReturnedNothing,
    UpdateAlreadyRunning,
    UpdateLocateFailed,
    UpdateChecking,
    UpdateStartFailed,
    UpdateFinished,
    UpdateFailedEmpty,
    UpdateFailedBody,
    SteerUnconfirmed,
    SteerLeftBehind,
    SteerBackInEditor,
    SteerAlreadyRead,
    QueuedCannotSend,
    BackgroundJobDone,
    VoiceWordsInsertedOne,
    VoiceWordsInsertedMany,
    VoiceHintRecognizing,
    VoiceHintSpeaking,
    LiveHintConnecting,
    LiveHintReconnecting,
    LiveHintReady,
    LiveHintCapturing,

    // --- prompt withdrawal, disconnect banners, replay stop reasons ---
    ReasonConnectionLost,
    ReasonTurnCancelled,
    ReasonTurnEnded,
    ReasonTurnStopped,
    ReplayEndedByLiveActivity,
    DisconnectConnectionClosed,
    DisconnectBridgeStopped,
    DisconnectEventStreamEnded,
    VoiceCaptureCancelledForPrompt,
    LiveVoiceCaptureCancelledForPrompt,

    // --- /mcp report & transcript note prefix ---
    McpServersHeader,
    McpNoServers,
    McpStatusEnabled,
    McpStatusDisabled,
    McpProbeConnected,
    McpProbeTransport,
    McpProbeTools,
    McpProbeResources,
    McpProbePrompts,
    TranscriptNotePrefix,

    // --- models picker, shortlist, /todo edits, failover, mouse, language ---
    PickerEmptyModels,
    ShortlistNoneInCatalog,
    ShortlistSkipped,
    ShortlistEmptyEntry,
    ShortlistDuplicateEntry,
    TodoNotAttached,
    TodoPendingChange,
    TodoReadOnlyNoRevision,
    TodoItemMissing,
    TodoInvalidStatus,
    FailoverSwitched,
    MouseReleaseRefused,
    LanguageChanged,
}

/// Look up `key` in `lang`; returns `None` when not translated so callers fall
/// back to English.
pub fn lookup(lang: Language, key: SessionKey) -> Option<&'static str> {
    use Language as L;
    use SessionKey as K;
    let text = match (lang, key) {
        // --- /session overlay ---
        (L::En, K::SessionId) => "ID",
        (L::Ko, K::SessionId) => "ID",
        (L::Jp, K::SessionId) => "ID",
        (L::Zh, K::SessionId) => "ID",
        (L::Es, K::SessionId) => "ID",

        (L::En, K::SessionFile) => "File",
        (L::Ko, K::SessionFile) => "파일",
        (L::Jp, K::SessionFile) => "ファイル",
        (L::Zh, K::SessionFile) => "文件",
        (L::Es, K::SessionFile) => "Archivo",

        (L::En, K::SessionFileRemote) => "kept by the remote harness",
        (L::Ko, K::SessionFileRemote) => "원격 하네스에 보관됨",
        (L::Jp, K::SessionFileRemote) => "リモートハーネス側で保持",
        (L::Zh, K::SessionFileRemote) => "由远程运行时保存",
        (L::Es, K::SessionFileRemote) => "guardado por el entorno remoto",

        (L::En, K::SessionFileNotYetWritten) => "{path} (not on disk yet; written after the first message)",
        (L::Ko, K::SessionFileNotYetWritten) => "{path} (아직 디스크에 기록되지 않음 · 첫 메시지 이후 저장)",
        (L::Jp, K::SessionFileNotYetWritten) => "{path} (まだディスク未保存・最初のメッセージ後に保存)",
        (L::Zh, K::SessionFileNotYetWritten) => "{path}（尚未写入磁盘；将在首条消息后保存）",
        (L::Es, K::SessionFileNotYetWritten) => {
            "{path} (aún no guardado en disco; se escribirá tras el primer mensaje)"
        }

        (L::En, K::SessionTitle) => "Title",
        (L::Ko, K::SessionTitle) => "제목",
        (L::Jp, K::SessionTitle) => "タイトル",
        (L::Zh, K::SessionTitle) => "标题",
        (L::Es, K::SessionTitle) => "Título",

        (L::En, K::SessionTitleNotListed) => "not in the session list",
        (L::Ko, K::SessionTitleNotListed) => "세션 목록에 없음",
        (L::Jp, K::SessionTitleNotListed) => "セッション一覧にありません",
        (L::Zh, K::SessionTitleNotListed) => "不在会话列表中",
        (L::Es, K::SessionTitleNotListed) => "no está en la lista de sesiones",

        (L::En, K::SessionTitleListError) => "could not list the sessions ({error})",
        (L::Ko, K::SessionTitleListError) => "세션 목록을 불러오지 못했습니다 ({error})",
        (L::Jp, K::SessionTitleListError) => "セッション一覧を取得できませんでした ({error})",
        (L::Zh, K::SessionTitleListError) => "无法列出会话（{error}）",
        (L::Es, K::SessionTitleListError) => "no se pudieron listar las sesiones ({error})",

        (L::En, K::SessionFolder) => "Folder",
        (L::Ko, K::SessionFolder) => "폴더",
        (L::Jp, K::SessionFolder) => "フォルダ",
        (L::Zh, K::SessionFolder) => "目录",
        (L::Es, K::SessionFolder) => "Carpeta",

        (L::En, K::SessionStatus) => "Status",
        (L::Ko, K::SessionStatus) => "상태",
        (L::Jp, K::SessionStatus) => "状態",
        (L::Zh, K::SessionStatus) => "状态",
        (L::Es, K::SessionStatus) => "Estado",

        (L::En, K::SessionServer) => "Server",
        (L::Ko, K::SessionServer) => "서버",
        (L::Jp, K::SessionServer) => "サーバー",
        (L::Zh, K::SessionServer) => "服务器",
        (L::Es, K::SessionServer) => "Servidor",

        (L::En, K::SessionProviderHeader) => "Provider",
        (L::Ko, K::SessionProviderHeader) => "공급자",
        (L::Jp, K::SessionProviderHeader) => "プロバイダー",
        (L::Zh, K::SessionProviderHeader) => "模型提供方",
        (L::Es, K::SessionProviderHeader) => "Proveedor",

        (L::En, K::SessionProviderName) => "Name",
        (L::Ko, K::SessionProviderName) => "이름",
        (L::Jp, K::SessionProviderName) => "名前",
        (L::Zh, K::SessionProviderName) => "名称",
        (L::Es, K::SessionProviderName) => "Nombre",

        (L::En, K::SessionProviderModel) => "Model",
        (L::Ko, K::SessionProviderModel) => "모델",
        (L::Jp, K::SessionProviderModel) => "モデル",
        (L::Zh, K::SessionProviderModel) => "模型",
        (L::Es, K::SessionProviderModel) => "Modelo",

        (L::En, K::SessionProviderServedBy) => "Served by",
        (L::Ko, K::SessionProviderServedBy) => "실제 제공 모델",
        (L::Jp, K::SessionProviderServedBy) => "提供元モデル",
        (L::Zh, K::SessionProviderServedBy) => "实际服务模型",
        (L::Es, K::SessionProviderServedBy) => "Servido por",

        (L::En, K::SessionProviderEffort) => "Effort",
        (L::Ko, K::SessionProviderEffort) => "추론 강도",
        (L::Jp, K::SessionProviderEffort) => "推論強度",
        (L::Zh, K::SessionProviderEffort) => "推理强度",
        (L::Es, K::SessionProviderEffort) => "Esfuerzo",

        (L::En, K::SessionProviderCredential) => "Credential",
        (L::Ko, K::SessionProviderCredential) => "인증 방식",
        (L::Jp, K::SessionProviderCredential) => "認証方式",
        (L::Zh, K::SessionProviderCredential) => "凭据方式",
        (L::Es, K::SessionProviderCredential) => "Credencial",

        (L::En, K::SessionMessagesHeader) => "Messages",
        (L::Ko, K::SessionMessagesHeader) => "메시지",
        (L::Jp, K::SessionMessagesHeader) => "メッセージ",
        (L::Zh, K::SessionMessagesHeader) => "消息",
        (L::Es, K::SessionMessagesHeader) => "Mensajes",

        (L::En, K::SessionMessagesUser) => "User",
        (L::Ko, K::SessionMessagesUser) => "사용자",
        (L::Jp, K::SessionMessagesUser) => "ユーザー",
        (L::Zh, K::SessionMessagesUser) => "用户",
        (L::Es, K::SessionMessagesUser) => "Usuario",

        (L::En, K::SessionMessagesAssistant) => "Assistant",
        (L::Ko, K::SessionMessagesAssistant) => "어시스턴트",
        (L::Jp, K::SessionMessagesAssistant) => "アシスタント",
        (L::Zh, K::SessionMessagesAssistant) => "助手",
        (L::Es, K::SessionMessagesAssistant) => "Asistente",

        (L::En, K::SessionMessagesToolCalls) => "Tool calls",
        (L::Ko, K::SessionMessagesToolCalls) => "도구 호출",
        (L::Jp, K::SessionMessagesToolCalls) => "ツール呼び出し",
        (L::Zh, K::SessionMessagesToolCalls) => "工具调用",
        (L::Es, K::SessionMessagesToolCalls) => "Llamadas de herramienta",

        (L::En, K::SessionMessagesTotal) => "Total",
        (L::Ko, K::SessionMessagesTotal) => "합계",
        (L::Jp, K::SessionMessagesTotal) => "合計",
        (L::Zh, K::SessionMessagesTotal) => "总计",
        (L::Es, K::SessionMessagesTotal) => "Total",

        (L::En, K::SessionMessagesError) => "could not read the history ({error})",
        (L::Ko, K::SessionMessagesError) => "대화 기록을 불러오지 못했습니다 ({error})",
        (L::Jp, K::SessionMessagesError) => "履歴を読み込めませんでした ({error})",
        (L::Zh, K::SessionMessagesError) => "无法读取历史记录（{error}）",
        (L::Es, K::SessionMessagesError) => "no se pudo leer el historial ({error})",

        (L::En, K::SessionTokensHeader) => "Tokens",
        (L::Ko, K::SessionTokensHeader) => "토큰",
        (L::Jp, K::SessionTokensHeader) => "トークン",
        (L::Zh, K::SessionTokensHeader) => "Token",
        (L::Es, K::SessionTokensHeader) => "Tokens",

        (L::En, K::SessionTokensError) => "could not read the usage ({error})",
        (L::Ko, K::SessionTokensError) => "사용량을 불러오지 못했습니다 ({error})",
        (L::Jp, K::SessionTokensError) => "使用量を読み込めませんでした ({error})",
        (L::Zh, K::SessionTokensError) => "无法读取用量信息（{error}）",
        (L::Es, K::SessionTokensError) => "no se pudo leer el uso ({error})",

        // --- /diff & /commit refusals ---
        (L::En, K::GitRefusalRemoteSession) => {
            "the session is behind an explicit socket or a remote bridge; its workspace is not this machine's, so git is not read"
        }
        (L::Ko, K::GitRefusalRemoteSession) => {
            "이 세션은 명시 소켓이나 원격 브리지 뒤에 있어 작업 폴더가 이 기기에 없으므로 git을 읽지 않습니다"
        }
        (L::Jp, K::GitRefusalRemoteSession) => {
            "このセッションは明示ソケットまたはリモートブリッジ経由のため、この端末上のワークスペースではなく git を読み取りません"
        }
        (L::Zh, K::GitRefusalRemoteSession) => {
            "该会话通过显式套接字或远程桥接运行，其工作目录不在本机，因此不读取 git 信息"
        }
        (L::Es, K::GitRefusalRemoteSession) => {
            "la sesión corre tras un socket explícito o un puente remoto; su espacio de trabajo no está en esta máquina, por lo que no se lee git"
        }

        (L::En, K::GitRefusalUnknownWorkspace) => {
            "the session did not report the directory it works in; there is no workspace here to read"
        }
        (L::Ko, K::GitRefusalUnknownWorkspace) => "세션이 작업 폴더를 보고하지 않아 읽을 작업 공간이 없습니다",
        (L::Jp, K::GitRefusalUnknownWorkspace) => {
            "セッションが作業ディレクトリを報告していないため、読み取れるワークスペースがありません"
        }
        (L::Zh, K::GitRefusalUnknownWorkspace) => "会话未报告工作目录；此处没有可读取的工作区",
        (L::Es, K::GitRefusalUnknownWorkspace) => {
            "la sesión no informó su directorio de trabajo; no hay espacio de trabajo que leer"
        }

        (L::En, K::GitRefusalNotARepository) => "{where} is not inside a git work tree",
        (L::Ko, K::GitRefusalNotARepository) => "{where} 경로는 git 작업 트리 안이 아닙니다",
        (L::Jp, K::GitRefusalNotARepository) => "{where} は git ワークツリー内ではありません",
        (L::Zh, K::GitRefusalNotARepository) => "{where} 不在 git 工作树内",
        (L::Es, K::GitRefusalNotARepository) => "{where} no está dentro de un árbol de trabajo git",

        (L::En, K::GitRefusalNothingStaged) => "nothing is staged, so there is nothing to review or commit",
        (L::Ko, K::GitRefusalNothingStaged) => "스테이징된 변경이 없어 검토하거나 커밋할 내용이 없습니다",
        (L::Jp, K::GitRefusalNothingStaged) => "ステージされた変更がないため、確認・コミットする内容がありません",
        (L::Zh, K::GitRefusalNothingStaged) => "暂存区没有更改，无可审查或提交的内容",
        (L::Es, K::GitRefusalNothingStaged) => "no hay cambios en el área de preparación para revisar ni confirmar",

        (L::En, K::GitRefusalTooManyFiles) => {
            "{count} files are staged; one review describes at most {max} exactly, so commit from a shell"
        }
        (L::Ko, K::GitRefusalTooManyFiles) => {
            "{count}개 파일이 스테이징되었습니다. 한 번의 검토는 최대 {max}개까지 정확히 표시하므로 셸에서 커밋하세요"
        }
        (L::Jp, K::GitRefusalTooManyFiles) => {
            "{count} 件のファイルがステージされています。1回のレビューで正確に扱える上限は {max} 件のため、シェルからコミットしてください"
        }
        (L::Zh, K::GitRefusalTooManyFiles) => "已暂存 {count} 个文件；单次审查最多精确列出 {max} 个，请在终端中提交",
        (L::Es, K::GitRefusalTooManyFiles) => {
            "hay {count} archivos preparados; una revisión describe como máximo {max} con exactitud, así que confirma desde la terminal"
        }

        (L::En, K::GitRefusalTooLarge) => {
            "the staged file list is too large to read completely, so the set cannot be previewed exactly"
        }
        (L::Ko, K::GitRefusalTooLarge) => {
            "스테이징된 파일 목록이 너무 커서 전부 읽을 수 없어 정확히 미리 볼 수 없습니다"
        }
        (L::Jp, K::GitRefusalTooLarge) => {
            "ステージされたファイル一覧が大きすぎて全件を読み込めないため、正確にプレビューできません"
        }
        (L::Zh, K::GitRefusalTooLarge) => "暂存文件列表过大，无法完整读取以精确预览",
        (L::Es, K::GitRefusalTooLarge) => {
            "la lista de archivos preparados es demasiado grande para leerla por completo y previsualizarla con exactitud"
        }

        (L::En, K::GitRefusalReviewOpen) => {
            "a reviewed staged set is already open; `/commit --yes` commits it and `/commit --cancel` discards it"
        }
        (L::Ko, K::GitRefusalReviewOpen) => {
            "이미 열려 있는 커밋 검토가 있습니다. `/commit --yes`로 커밋하거나 `/commit --cancel`로 취소하세요"
        }
        (L::Jp, K::GitRefusalReviewOpen) => {
            "確認待ちのコミットレビューがすでに開いています。`/commit --yes` でコミット、`/commit --cancel` で破棄します"
        }
        (L::Zh, K::GitRefusalReviewOpen) => "已有打开的提交审查；使用 `/commit --yes` 提交，或 `/commit --cancel` 放弃",
        (L::Es, K::GitRefusalReviewOpen) => {
            "ya hay una revisión abierta; `/commit --yes` la confirma y `/commit --cancel` la descarta"
        }

        (L::En, K::GitRefusalNoReview) => "no staged set was reviewed; `/commit <message>` previews one first",
        (L::Ko, K::GitRefusalNoReview) => {
            "검토 중인 스테이징 변경이 없습니다. 먼저 `/commit <message>`로 미리 확인하세요"
        }
        (L::Jp, K::GitRefusalNoReview) => {
            "レビュー済みのステージ変更がありません。先に `/commit <message>` で確認してください"
        }
        (L::Zh, K::GitRefusalNoReview) => "尚无已审查的暂存集；请先运行 `/commit <message>` 预览",
        (L::Es, K::GitRefusalNoReview) => {
            "no se ha revisado ningún conjunto preparado; ejecuta primero `/commit <message>` para previsualizarlo"
        }

        (L::En, K::GitRefusalDetached) => {
            "HEAD is detached, so there is no branch to commit to; check out a branch and review again"
        }
        (L::Ko, K::GitRefusalDetached) => {
            "HEAD가 분리된 상태라 커밋할 브랜치가 없습니다. 브랜치를 체크아웃한 뒤 다시 검토하세요"
        }
        (L::Jp, K::GitRefusalDetached) => {
            "HEAD が切り離されているためコミット先のブランチがありません。ブランチをチェックアウトしてからやり直してください"
        }
        (L::Zh, K::GitRefusalDetached) => "当前处于分离 HEAD 状态，没有可提交的分支；请先检出分支再重新审查",
        (L::Es, K::GitRefusalDetached) => {
            "HEAD está separado y no hay rama donde confirmar; cambia a una rama y vuelve a revisar"
        }

        (L::En, K::GitRefusalNotABranch) => {
            "HEAD names `{reference}`, which is not a local branch; check out a branch and review again"
        }
        (L::Ko, K::GitRefusalNotABranch) => {
            "HEAD가 로컬 브랜치가 아닌 `{reference}`을(를) 가리키고 있습니다. 브랜치를 체크아웃한 뒤 다시 검토하세요"
        }
        (L::Jp, K::GitRefusalNotABranch) => {
            "HEAD はローカルブランチではない `{reference}` を指しています。ブランチをチェックアウトしてからやり直してください"
        }
        (L::Zh, K::GitRefusalNotABranch) => "HEAD 指向非本地分支 `{reference}`；请检出本地分支后重新审查",
        (L::Es, K::GitRefusalNotABranch) => {
            "HEAD apunta a `{reference}`, que no es una rama local; cambia a una rama y vuelve a revisar"
        }

        (L::En, K::GitRefusalHooked) => {
            "this repository configures the hook(s) {hooks}; this client does not run repository hooks, so nothing was committed. Run `/diff staged`, then `git commit` in a terminal to let the hooks run"
        }
        (L::Ko, K::GitRefusalHooked) => {
            "이 저장소에는 훅({hooks})이 설정되어 있습니다. 이 클라이언트는 저장소 훅을 실행하지 않으므로 커밋하지 않았습니다. `/diff staged`로 확인한 뒤 터미널에서 `git commit`을 실행하세요"
        }
        (L::Jp, K::GitRefusalHooked) => {
            "このリポジトリにはフック({hooks})が設定されています。このクライアントはフックを実行しないためコミットしませんでした。`/diff staged` で確認後、端末から `git commit` を実行してください"
        }
        (L::Zh, K::GitRefusalHooked) => {
            "该仓库配置了钩子 {hooks}；此客户端不运行仓库钩子，因此未提交。请先运行 `/diff staged`，再在终端执行 `git commit`"
        }
        (L::Es, K::GitRefusalHooked) => {
            "este repositorio configura los hooks {hooks}; este cliente no ejecuta hooks del repositorio, así que no se confirmó nada. Ejecuta `/diff staged` y luego `git commit` en una terminal"
        }

        (L::En, K::GitRefusalStale) => {
            "{moved} changed after review {reviewed}, so nothing was committed; `/diff staged` reads the current set and `/commit <message>` reviews it again"
        }
        (L::Ko, K::GitRefusalStale) => {
            "검토 {reviewed} 이후 {moved} 상태가 바뀌어 커밋하지 않았습니다. `/diff staged`로 현재 변경을 확인하고 `/commit <message>`로 다시 검토하세요"
        }
        (L::Jp, K::GitRefusalStale) => {
            "レビュー {reviewed} の後に {moved} が変更されたためコミットしませんでした。`/diff staged` で確認し、`/commit <message>` で再レビューしてください"
        }
        (L::Zh, K::GitRefusalStale) => {
            "审查 {reviewed} 之后 {moved} 已发生变化，因此未提交；请用 `/diff staged` 查看当前暂存集，并用 `/commit <message>` 重新审查"
        }
        (L::Es, K::GitRefusalStale) => {
            "{moved} cambió tras la revisión {reviewed}, así que no se confirmó nada; usa `/diff staged` y revisa de nuevo con `/commit <message>`"
        }

        // --- attachments, packages, /update, steering, queue, voice/live ---
        (L::En, K::ImageCapReached) => "image: this client has attached as many images as it can number",
        (L::Ko, K::ImageCapReached) => "이미지: 이 클라이언트가 번호를 붙일 수 있는 최대 이미지 수에 도달했습니다",
        (L::Jp, K::ImageCapReached) => "画像: 番号付けできる最大添付数に達しました",
        (L::Zh, K::ImageCapReached) => "图片：已达到此客户端可编号的图片上限",
        (L::Es, K::ImageCapReached) => "imagen: este cliente alcanzó el número máximo de imágenes adjuntas",

        (L::En, K::PasteCapReached) => "paste: this client has attached as many pastes as it can number",
        (L::Ko, K::PasteCapReached) => "붙여넣기: 이 클라이언트가 번호를 붙일 수 있는 최대 붙여넣기 수에 도달했습니다",
        (L::Jp, K::PasteCapReached) => "貼り付け: 番号付けできる最大添付数に達しました",
        (L::Zh, K::PasteCapReached) => "粘贴：已达到此客户端可编号的粘贴片段上限",
        (L::Es, K::PasteCapReached) => "pegado: este cliente alcanzó el número máximo de fragmentos pegados",

        (L::En, K::PackageExpandedEmpty) => "`{display}` expanded to nothing; nothing was sent",
        (L::Ko, K::PackageExpandedEmpty) => "`{display}` 확장 결과가 비어 있어 아무것도 보내지 않았습니다",
        (L::Jp, K::PackageExpandedEmpty) => "`{display}` の展開結果が空のため、送信しませんでした",
        (L::Zh, K::PackageExpandedEmpty) => "`{display}` 展开为空；未发送任何内容",
        (L::Es, K::PackageExpandedEmpty) => "`{display}` se expandió a vacío; no se envió nada",

        (L::En, K::PackageReturnedNothing) => "`{display}` returned nothing",
        (L::Ko, K::PackageReturnedNothing) => "`{display}` 출력이 없습니다",
        (L::Jp, K::PackageReturnedNothing) => "`{display}` は何も返しませんでした",
        (L::Zh, K::PackageReturnedNothing) => "`{display}` 未返回任何内容",
        (L::Es, K::PackageReturnedNothing) => "`{display}` no devolvió nada",

        (L::En, K::UpdateAlreadyRunning) => "update: an update is already running; wait for it to finish",
        (L::Ko, K::UpdateAlreadyRunning) => "업데이트: 이미 업데이트가 진행 중입니다. 끝날 때까지 기다려 주세요",
        (L::Jp, K::UpdateAlreadyRunning) => "更新: すでに更新が実行中です。完了までお待ちください",
        (L::Zh, K::UpdateAlreadyRunning) => "更新：已有更新正在运行；请等待其完成",
        (L::Es, K::UpdateAlreadyRunning) => "actualización: ya hay una actualización en curso; espera a que termine",

        (L::En, K::UpdateLocateFailed) => "update: could not locate this client ({error}); using horon-agent from PATH",
        (L::Ko, K::UpdateLocateFailed) => {
            "업데이트: 현재 클라이언트 경로를 찾지 못해({error}) PATH의 horon-agent를 사용합니다"
        }
        (L::Jp, K::UpdateLocateFailed) => {
            "更新: このクライアントの場所を特定できなかったため({error})、PATH の horon-agent を使用します"
        }
        (L::Zh, K::UpdateLocateFailed) => "更新：无法定位当前客户端（{error}）；将使用 PATH 中的 horon-agent",
        (L::Es, K::UpdateLocateFailed) => {
            "actualización: no se pudo localizar este cliente ({error}); se usará horon-agent desde PATH"
        }

        (L::En, K::UpdateChecking) => "update: checking for a new release with {binary} update; sessions keep running",
        (L::Ko, K::UpdateChecking) => {
            "업데이트: `{binary} update`로 새 릴리스를 확인하는 중입니다. 세션은 계속 유지됩니다"
        }
        (L::Jp, K::UpdateChecking) => {
            "更新: `{binary} update` で最新リリースを確認しています。セッションは維持されます"
        }
        (L::Zh, K::UpdateChecking) => "更新：正在通过 `{binary} update` 检查新版本；会话将继续运行",
        (L::Es, K::UpdateChecking) => {
            "actualización: comprobando una nueva versión con `{binary} update`; las sesiones siguen activas"
        }

        (L::En, K::UpdateStartFailed) => "update: could not start the update: {error}",
        (L::Ko, K::UpdateStartFailed) => "업데이트: 업데이트를 시작하지 못했습니다: {error}",
        (L::Jp, K::UpdateStartFailed) => "更新: 更新を開始できませんでした: {error}",
        (L::Zh, K::UpdateStartFailed) => "更新：无法启动更新：{error}",
        (L::Es, K::UpdateStartFailed) => "actualización: no se pudo iniciar la actualización: {error}",

        (L::En, K::UpdateFinished) => {
            "update finished:\n{body}\nThis client keeps its current version until you restart horon-tui."
        }
        (L::Ko, K::UpdateFinished) => "업데이트 완료:\n{body}\nhoron-tui를 다시 시작할 때까지 현재 버전이 유지됩니다.",
        (L::Jp, K::UpdateFinished) => {
            "更新が完了しました:\n{body}\nhoron-tui を再起動するまで現在のバージョンが使われます。"
        }
        (L::Zh, K::UpdateFinished) => "更新完成：\n{body}\n重启 horon-tui 之前将继续运行当前版本。",
        (L::Es, K::UpdateFinished) => {
            "actualización finalizada:\n{body}\nEste cliente mantendrá su versión actual hasta que reinicies horon-tui."
        }

        (L::En, K::UpdateFailedEmpty) => "update failed and printed nothing; see ~/.horon/logs",
        (L::Ko, K::UpdateFailedEmpty) => "업데이트에 실패했으며 출력이 없습니다. ~/.horon/logs를 확인하세요",
        (L::Jp, K::UpdateFailedEmpty) => "更新に失敗し出力もありませんでした。~/.horon/logs を確認してください",
        (L::Zh, K::UpdateFailedEmpty) => "更新失败且无输出；请查看 ~/.horon/logs",
        (L::Es, K::UpdateFailedEmpty) => "la actualización falló sin salida; revisa ~/.horon/logs",

        (L::En, K::UpdateFailedBody) => "update failed:\n{body}",
        (L::Ko, K::UpdateFailedBody) => "업데이트 실패:\n{body}",
        (L::Jp, K::UpdateFailedBody) => "更新に失敗しました:\n{body}",
        (L::Zh, K::UpdateFailedBody) => "更新失败：\n{body}",
        (L::Es, K::UpdateFailedBody) => "falló la actualización:\n{body}",

        (L::En, K::SteerUnconfirmed) => {
            "no turn read a message sent into the session and the harness no longer holds it; it is back in the editor"
        }
        (L::Ko, K::SteerUnconfirmed) => {
            "세션에 보낸 메시지를 어떤 턴도 읽지 않았고 하네스도 보관하고 있지 않아 입력창으로 되돌렸습니다"
        }
        (L::Jp, K::SteerUnconfirmed) => {
            "セッションへ送ったメッセージはいずれのターンにも読まれずハーネスにも残っていないため、入力欄へ戻しました"
        }
        (L::Zh, K::SteerUnconfirmed) => "发送到会话的消息未被任何轮次读取且运行时不再保留，已放回输入框",
        (L::Es, K::SteerUnconfirmed) => {
            "ningún turno leyó el mensaje enviado a la sesión y el entorno ya no lo retiene; volvió al editor"
        }

        (L::En, K::SteerLeftBehind) => {
            "a message sent into the session you left was not read there; it is back in the editor"
        }
        (L::Ko, K::SteerLeftBehind) => "떠난 세션에 보낸 메시지가 읽히지 않아 입력창으로 되돌렸습니다",
        (L::Jp, K::SteerLeftBehind) => "離れたセッションへ送ったメッセージは読まれなかったため、入力欄へ戻しました",
        (L::Zh, K::SteerLeftBehind) => "发往已离开会话的消息未被读取，已放回输入框",
        (L::Es, K::SteerLeftBehind) => "un mensaje enviado a la sesión que dejaste no se leyó allí; volvió al editor",

        (L::En, K::SteerBackInEditor) => "{message}; it is back in the editor",
        (L::Ko, K::SteerBackInEditor) => "{message}; 입력창으로 되돌렸습니다",
        (L::Jp, K::SteerBackInEditor) => "{message}。入力欄に戻しました",
        (L::Zh, K::SteerBackInEditor) => "{message}；已放回输入框",
        (L::Es, K::SteerBackInEditor) => "{message}; volvió al editor",

        (L::En, K::SteerAlreadyRead) => "{count} message(s) were already read by the turn and stay in the conversation",
        (L::Ko, K::SteerAlreadyRead) => "메시지 {count}건은 이미 현재 턴이 읽어 대화에 그대로 남습니다",
        (L::Jp, K::SteerAlreadyRead) => "{count} 件のメッセージはすでにターンに読まれているため会話に残ります",
        (L::Zh, K::SteerAlreadyRead) => "已有 {count} 条消息被当前轮次读取，将继续保留在对话中",
        (L::Es, K::SteerAlreadyRead) => {
            "{count} mensaje(s) ya fueron leídos por el turno y permanecen en la conversación"
        }

        (L::En, K::QueuedCannotSend) => "{waiting} queued message(s) cannot be sent",
        (L::Ko, K::QueuedCannotSend) => "대기 중인 메시지 {waiting}건을 보낼 수 없습니다",
        (L::Jp, K::QueuedCannotSend) => "待機中のメッセージ {waiting} 件を送信できません",
        (L::Zh, K::QueuedCannotSend) => "有 {waiting} 条排队消息无法发送",
        (L::Es, K::QueuedCannotSend) => "no se pueden enviar {waiting} mensaje(s) en cola",

        (L::En, K::BackgroundJobDone) => "background job · {label} · {summary}",
        (L::Ko, K::BackgroundJobDone) => "백그라운드 작업 · {label} · {summary}",
        (L::Jp, K::BackgroundJobDone) => "バックグラウンドジョブ · {label} · {summary}",
        (L::Zh, K::BackgroundJobDone) => "后台任务 · {label} · {summary}",
        (L::Es, K::BackgroundJobDone) => "tarea en segundo plano · {label} · {summary}",

        (L::En, K::VoiceWordsInsertedOne) => "voice: {words} word inserted into the draft (not sent); enter sends it",
        (L::Ko, K::VoiceWordsInsertedOne) => {
            "음성: {words}개 단어를 입력창에 넣었습니다(아직 전송 안 함). enter를 누르면 전송합니다"
        }
        (L::Jp, K::VoiceWordsInsertedOne) => "音声: {words} 語を入力欄に挿入しました(未送信)。enter で送信します",
        (L::Zh, K::VoiceWordsInsertedOne) => "语音：已将 {words} 个词插入草稿（未发送）；按 enter 发送",
        (L::Es, K::VoiceWordsInsertedOne) => {
            "voz: {words} palabra insertada en el borrador (sin enviar); pulsa enter para enviar"
        }

        (L::En, K::VoiceWordsInsertedMany) => "voice: {words} words inserted into the draft (not sent); enter sends it",
        (L::Ko, K::VoiceWordsInsertedMany) => {
            "음성: {words}개 단어를 입력창에 넣었습니다(아직 전송 안 함). enter를 누르면 전송합니다"
        }
        (L::Jp, K::VoiceWordsInsertedMany) => "音声: {words} 語を入力欄に挿入しました(未送信)。enter で送信します",
        (L::Zh, K::VoiceWordsInsertedMany) => "语音：已将 {words} 个词插入草稿（未发送）；按 enter 发送",
        (L::Es, K::VoiceWordsInsertedMany) => {
            "voz: {words} palabras insertadas en el borrador (sin enviar); pulsa enter para enviar"
        }

        (L::En, K::VoiceHintRecognizing) => "voice: recognizing on this device; /voice cancel discards it",
        (L::Ko, K::VoiceHintRecognizing) => "음성: 이 기기에서 음성을 인식하는 중입니다. /voice cancel로 취소합니다",
        (L::Jp, K::VoiceHintRecognizing) => "音声: この端末で音声認識中です。/voice cancel で破棄します",
        (L::Zh, K::VoiceHintRecognizing) => "语音：正在本机识别；使用 /voice cancel 放弃",
        (L::Es, K::VoiceHintRecognizing) => "voz: reconociendo en este dispositivo; /voice cancel lo descarta",

        (L::En, K::VoiceHintSpeaking) => "voice: speaking; /voice stop or esc stops it",
        (L::Ko, K::VoiceHintSpeaking) => "음성: 읽어 주는 중입니다. /voice stop 또는 esc로 중지합니다",
        (L::Jp, K::VoiceHintSpeaking) => "音声: 読み上げ中です。/voice stop または esc で停止します",
        (L::Zh, K::VoiceHintSpeaking) => "语音：正在朗读；使用 /voice stop 或 esc 停止",
        (L::Es, K::VoiceHintSpeaking) => "voz: leyendo; /voice stop o esc lo detiene",

        (L::En, K::LiveHintConnecting) => "live voice: connecting; /live stop keeps text mode",
        (L::Ko, K::LiveHintConnecting) => "실시간 음성: 연결 중입니다. /live stop으로 텍스트 모드를 유지합니다",
        (L::Jp, K::LiveHintConnecting) => "ライブ音声: 接続中です。/live stop でテキスト入力を維持します",
        (L::Zh, K::LiveHintConnecting) => "实时语音：正在连接；使用 /live stop 保持文本模式",
        (L::Es, K::LiveHintConnecting) => "voz en vivo: conectando; /live stop mantiene el modo de texto",

        (L::En, K::LiveHintReconnecting) => "live voice: reconnecting; /live stop keeps text mode",
        (L::Ko, K::LiveHintReconnecting) => "실시간 음성: 다시 연결 중입니다. /live stop으로 텍스트 모드를 유지합니다",
        (L::Jp, K::LiveHintReconnecting) => "ライブ音声: 再接続中です。/live stop でテキスト入力を維持します",
        (L::Zh, K::LiveHintReconnecting) => "实时语音：正在重连；使用 /live stop 保持文本模式",
        (L::Es, K::LiveHintReconnecting) => "voz en vivo: reconectando; /live stop mantiene el modo de texto",

        (L::En, K::LiveHintReady) => "live voice: ready; /live talk starts capture, /live leave exits",
        (L::Ko, K::LiveHintReady) => "실시간 음성: 준비됨. /live talk로 녹음 시작, /live leave로 종료",
        (L::Jp, K::LiveHintReady) => "ライブ音声: 待機中。/live talk で録音開始、/live leave で終了",
        (L::Zh, K::LiveHintReady) => "实时语音：就绪；/live talk 开始采集，/live leave 退出",
        (L::Es, K::LiveHintReady) => "voz en vivo: listo; /live talk inicia captura, /live leave sale",

        (L::En, K::LiveHintCapturing) => "live voice: capturing; /live end sends, esc cancels, /live leave exits",
        (L::Ko, K::LiveHintCapturing) => "실시간 음성: 녹음 중. /live end로 전송, esc 취소, /live leave 종료",
        (L::Jp, K::LiveHintCapturing) => "ライブ音声: 録音中。/live end で送信、esc でキャンセル、/live leave で終了",
        (L::Zh, K::LiveHintCapturing) => "实时语音：正在采集；/live end 发送，esc 取消，/live leave 退出",
        (L::Es, K::LiveHintCapturing) => "voz en vivo: capturando; /live end envía, esc cancela, /live leave sale",

        // --- prompt withdrawal, disconnect banners, replay stop reasons ---
        (L::En, K::ReasonConnectionLost) => "the connection was lost",
        (L::Ko, K::ReasonConnectionLost) => "연결이 끊어졌습니다",
        (L::Jp, K::ReasonConnectionLost) => "接続が切断されました",
        (L::Zh, K::ReasonConnectionLost) => "连接已断开",
        (L::Es, K::ReasonConnectionLost) => "se perdió la conexión",

        (L::En, K::ReasonTurnCancelled) => "the turn was cancelled",
        (L::Ko, K::ReasonTurnCancelled) => "턴이 취소되었습니다",
        (L::Jp, K::ReasonTurnCancelled) => "ターンがキャンセルされました",
        (L::Zh, K::ReasonTurnCancelled) => "轮次已取消",
        (L::Es, K::ReasonTurnCancelled) => "el turno fue cancelado",

        (L::En, K::ReasonTurnEnded) => "the turn ended",
        (L::Ko, K::ReasonTurnEnded) => "턴이 끝났습니다",
        (L::Jp, K::ReasonTurnEnded) => "ターンが終了しました",
        (L::Zh, K::ReasonTurnEnded) => "轮次已结束",
        (L::Es, K::ReasonTurnEnded) => "el turno terminó",

        (L::En, K::ReasonTurnStopped) => "the turn stopped",
        (L::Ko, K::ReasonTurnStopped) => "턴이 중지되었습니다",
        (L::Jp, K::ReasonTurnStopped) => "ターンが停止しました",
        (L::Zh, K::ReasonTurnStopped) => "轮次已停止",
        (L::Es, K::ReasonTurnStopped) => "el turno se detuvo",

        (L::En, K::ReplayEndedByLiveActivity) => "ended by live activity",
        (L::Ko, K::ReplayEndedByLiveActivity) => "실시간 대화 활동으로 종료됨",
        (L::Jp, K::ReplayEndedByLiveActivity) => "ライブ操作により終了",
        (L::Zh, K::ReplayEndedByLiveActivity) => "因实时对话活动而结束",
        (L::Es, K::ReplayEndedByLiveActivity) => "finalizada por actividad en vivo",

        (L::En, K::DisconnectConnectionClosed) => "the harness connection closed",
        (L::Ko, K::DisconnectConnectionClosed) => "하네스 연결이 닫혔습니다",
        (L::Jp, K::DisconnectConnectionClosed) => "ハーネス接続が閉じられました",
        (L::Zh, K::DisconnectConnectionClosed) => "运行时连接已关闭",
        (L::Es, K::DisconnectConnectionClosed) => "la conexión del entorno se cerró",

        (L::En, K::DisconnectBridgeStopped) => "the harness bridge stopped",
        (L::Ko, K::DisconnectBridgeStopped) => "하네스 브리지가 중지되었습니다",
        (L::Jp, K::DisconnectBridgeStopped) => "ハーネスブリッジが停止しました",
        (L::Zh, K::DisconnectBridgeStopped) => "运行时桥接已停止",
        (L::Es, K::DisconnectBridgeStopped) => "el puente del entorno se detuvo",

        (L::En, K::DisconnectEventStreamEnded) => "the event stream ended: {error}",
        (L::Ko, K::DisconnectEventStreamEnded) => "이벤트 스트림이 종료되었습니다: {error}",
        (L::Jp, K::DisconnectEventStreamEnded) => "イベントストリームが終了しました: {error}",
        (L::Zh, K::DisconnectEventStreamEnded) => "事件流已结束：{error}",
        (L::Es, K::DisconnectEventStreamEnded) => "el flujo de eventos terminó: {error}",

        (L::En, K::VoiceCaptureCancelledForPrompt) => "voice: capture cancelled because a prompt arrived",
        (L::Ko, K::VoiceCaptureCancelledForPrompt) => "음성: 확인 요청이 도착해 녹음을 취소했습니다",
        (L::Jp, K::VoiceCaptureCancelledForPrompt) => "音声: 確認プロンプトが届いたため録音をキャンセルしました",
        (L::Zh, K::VoiceCaptureCancelledForPrompt) => "语音：因收到确认提示，已取消录音",
        (L::Es, K::VoiceCaptureCancelledForPrompt) => "voz: captura cancelada porque llegó una solicitud",

        (L::En, K::LiveVoiceCaptureCancelledForPrompt) => {
            "live voice: active capture cancelled because a prompt arrived"
        }
        (L::Ko, K::LiveVoiceCaptureCancelledForPrompt) => {
            "실시간 음성: 확인 요청이 도착해 진행 중인 녹음을 취소했습니다"
        }
        (L::Jp, K::LiveVoiceCaptureCancelledForPrompt) => {
            "ライブ音声: 確認プロンプトが届いたため進行中の録音をキャンセルしました"
        }
        (L::Zh, K::LiveVoiceCaptureCancelledForPrompt) => "实时语音：因收到确认提示，已取消当前录音",
        (L::Es, K::LiveVoiceCaptureCancelledForPrompt) => {
            "voz en vivo: captura activa cancelada porque llegó una solicitud"
        }

        // --- /mcp report & transcript note prefix ---
        (L::En, K::McpServersHeader) => "Trusted MCP servers",
        (L::Ko, K::McpServersHeader) => "신뢰된 MCP 서버",
        (L::Jp, K::McpServersHeader) => "信頼済み MCP サーバー",
        (L::Zh, K::McpServersHeader) => "受信任的 MCP 服务器",
        (L::Es, K::McpServersHeader) => "Servidores MCP confiables",

        (L::En, K::McpNoServers) => "No servers in the trusted configuration.",
        (L::Ko, K::McpNoServers) => "신뢰된 설정에 등록된 서버가 없습니다.",
        (L::Jp, K::McpNoServers) => "信頼済み設定にサーバーがありません。",
        (L::Zh, K::McpNoServers) => "受信任配置中没有服务器。",
        (L::Es, K::McpNoServers) => "No hay servidores en la configuración confiable.",

        (L::En, K::McpStatusEnabled) => "enabled",
        (L::Ko, K::McpStatusEnabled) => "활성",
        (L::Jp, K::McpStatusEnabled) => "有効",
        (L::Zh, K::McpStatusEnabled) => "已启用",
        (L::Es, K::McpStatusEnabled) => "habilitado",

        (L::En, K::McpStatusDisabled) => "disabled",
        (L::Ko, K::McpStatusDisabled) => "비활성",
        (L::Jp, K::McpStatusDisabled) => "無効",
        (L::Zh, K::McpStatusDisabled) => "已禁用",
        (L::Es, K::McpStatusDisabled) => "deshabilitado",

        (L::En, K::McpProbeConnected) => "MCP probe connected: {name}",
        (L::Ko, K::McpProbeConnected) => "MCP 연결 확인됨: {name}",
        (L::Jp, K::McpProbeConnected) => "MCP プローブ接続成功: {name}",
        (L::Zh, K::McpProbeConnected) => "MCP 探测已连接：{name}",
        (L::Es, K::McpProbeConnected) => "Prueba MCP conectada: {name}",

        (L::En, K::McpProbeTransport) => "Transport: {transport}",
        (L::Ko, K::McpProbeTransport) => "전송 방식: {transport}",
        (L::Jp, K::McpProbeTransport) => "トランスポート: {transport}",
        (L::Zh, K::McpProbeTransport) => "传输方式：{transport}",
        (L::Es, K::McpProbeTransport) => "Transporte: {transport}",

        (L::En, K::McpProbeTools) => "Tools: {tools} ({count} available)",
        (L::Ko, K::McpProbeTools) => "도구: {tools} ({count}개 사용 가능)",
        (L::Jp, K::McpProbeTools) => "ツール: {tools} ({count} 件利用可能)",
        (L::Zh, K::McpProbeTools) => "工具：{tools}（可用 {count} 个）",
        (L::Es, K::McpProbeTools) => "Herramientas: {tools} ({count} disponibles)",

        (L::En, K::McpProbeResources) => "Resources: {resources}",
        (L::Ko, K::McpProbeResources) => "리소스: {resources}",
        (L::Jp, K::McpProbeResources) => "リソース: {resources}",
        (L::Zh, K::McpProbeResources) => "资源：{resources}",
        (L::Es, K::McpProbeResources) => "Recursos: {resources}",

        (L::En, K::McpProbePrompts) => "Prompts: {prompts}",
        (L::Ko, K::McpProbePrompts) => "프롬프트: {prompts}",
        (L::Jp, K::McpProbePrompts) => "プロンプト: {prompts}",
        (L::Zh, K::McpProbePrompts) => "提示词：{prompts}",
        (L::Es, K::McpProbePrompts) => "Prompts: {prompts}",

        (L::En, K::TranscriptNotePrefix) => "note: ",
        (L::Ko, K::TranscriptNotePrefix) => "메모: ",
        (L::Jp, K::TranscriptNotePrefix) => "メモ: ",
        (L::Zh, K::TranscriptNotePrefix) => "备注: ",
        (L::Es, K::TranscriptNotePrefix) => "nota: ",

        // --- models picker, shortlist, /todo edits, failover, mouse, language ---
        (L::En, K::PickerEmptyModels) => "the harness reported no models",
        (L::Ko, K::PickerEmptyModels) => "하네스가 보고한 모델이 없습니다",
        (L::Jp, K::PickerEmptyModels) => "ハーネスから報告されたモデルはありません",
        (L::Zh, K::PickerEmptyModels) => "后端未报告任何模型",
        (L::Es, K::PickerEmptyModels) => "el harness no informó ningún modelo",

        (L::En, K::ShortlistNoneInCatalog) => {
            "none of the models in models.shortlist is in the harness catalog: {names}; open the model list to see the models it offers"
        }
        (L::Ko, K::ShortlistNoneInCatalog) => {
            "models.shortlist의 모델이 하네스 목록에 하나도 없습니다: {names}. 모델 목록을 열어 사용 가능한 모델을 확인하세요"
        }
        (L::Jp, K::ShortlistNoneInCatalog) => {
            "models.shortlist のモデルがハーネス一覧にありません: {names}。モデル一覧を開いて利用可能なモデルを確認してください"
        }
        (L::Zh, K::ShortlistNoneInCatalog) => {
            "models.shortlist 中的模型均不在后端目录中：{names}；请打开模型列表查看可用模型"
        }
        (L::Es, K::ShortlistNoneInCatalog) => {
            "ninguno de los modelos de models.shortlist está en el catálogo del harness: {names}; abre la lista de modelos para ver los disponibles"
        }

        (L::En, K::ShortlistSkipped) => "models.shortlist: the harness does not list {names}; skipped",
        (L::Ko, K::ShortlistSkipped) => "models.shortlist: 하네스 목록에 {names} 모델이 없어 건너뛰었습니다",
        (L::Jp, K::ShortlistSkipped) => "models.shortlist: ハーネス一覧に {names} がないためスキップしました",
        (L::Zh, K::ShortlistSkipped) => "models.shortlist：后端未列出 {names}；已跳过",
        (L::Es, K::ShortlistSkipped) => "models.shortlist: el harness no lista {names}; omitido",

        (L::En, K::ShortlistEmptyEntry) => "models.shortlist has an empty entry; ignored",
        (L::Ko, K::ShortlistEmptyEntry) => "models.shortlist에 빈 항목이 있어 무시했습니다",
        (L::Jp, K::ShortlistEmptyEntry) => "models.shortlist に空の項目があるため無視しました",
        (L::Zh, K::ShortlistEmptyEntry) => "models.shortlist 包含空条目；已忽略",
        (L::Es, K::ShortlistEmptyEntry) => "models.shortlist tiene una entrada vacía; se omitió",

        (L::En, K::ShortlistDuplicateEntry) => "models.shortlist names `{name}` twice; the later entry is ignored",
        (L::Ko, K::ShortlistDuplicateEntry) => "models.shortlist에 `{name}`이 중복되어 뒤 항목을 무시했습니다",
        (L::Jp, K::ShortlistDuplicateEntry) => "models.shortlist に `{name}` が重複しているため後の項目を無視しました",
        (L::Zh, K::ShortlistDuplicateEntry) => "models.shortlist 中重复指定了 `{name}`；已忽略后一项",
        (L::Es, K::ShortlistDuplicateEntry) => {
            "models.shortlist nombra `{name}` dos veces; se ignora la entrada posterior"
        }

        (L::En, K::TodoNotAttached) => "todo: not attached to a session",
        (L::Ko, K::TodoNotAttached) => "할 일: 연결된 세션이 없습니다",
        (L::Jp, K::TodoNotAttached) => "タスク: セッションに接続されていません",
        (L::Zh, K::TodoNotAttached) => "待办：未连接到会话",
        (L::Es, K::TodoNotAttached) => "todo: no hay ninguna sesión conectada",

        (L::En, K::TodoPendingChange) => "todo: waiting for the previous change to be answered",
        (L::Ko, K::TodoPendingChange) => "할 일: 이전 변경 응답을 기다리는 중입니다",
        (L::Jp, K::TodoPendingChange) => "タスク: 前の変更への応答を待っています",
        (L::Zh, K::TodoPendingChange) => "待办：正在等待上一次更改的响应",
        (L::Es, K::TodoPendingChange) => "todo: esperando respuesta al cambio anterior",

        (L::En, K::TodoReadOnlyNoRevision) => {
            "todo: this harness did not report a list revision; the list is read-only"
        }
        (L::Ko, K::TodoReadOnlyNoRevision) => "할 일: 하네스가 목록 버전을 보고하지 않아 읽기 전용입니다",
        (L::Jp, K::TodoReadOnlyNoRevision) => {
            "タスク: このハーネスは一覧リビジョンを報告していないため読み取り専用です"
        }
        (L::Zh, K::TodoReadOnlyNoRevision) => "待办：此后端未报告列表修订号；列表为只读",
        (L::Es, K::TodoReadOnlyNoRevision) => {
            "todo: este harness no informó una revisión de lista; la lista es de solo lectura"
        }

        (L::En, K::TodoItemMissing) => {
            "todo: that item is no longer in the list; reopen the list to see the current one"
        }
        (L::Ko, K::TodoItemMissing) => {
            "할 일: 해당 항목이 목록에 더 이상 없습니다. 목록을 다시 열어 최신 상태를 확인하세요"
        }
        (L::Jp, K::TodoItemMissing) => "タスク: その項目は一覧にありません。最新の一覧を見るには開き直してください",
        (L::Zh, K::TodoItemMissing) => "待办：该条目已不在列表中；请重新打开列表查看最新状态",
        (L::Es, K::TodoItemMissing) => {
            "todo: ese elemento ya no está en la lista; vuelve a abrir la lista para ver la actual"
        }

        (L::En, K::TodoInvalidStatus) => "todo: that status is not one the harness accepts",
        (L::Ko, K::TodoInvalidStatus) => "할 일: 하네스가 허용하지 않는 상태입니다",
        (L::Jp, K::TodoInvalidStatus) => "タスク: このハーネスが受け入れない状態です",
        (L::Zh, K::TodoInvalidStatus) => "待办：后端不接受该状态",
        (L::Es, K::TodoInvalidStatus) => "todo: el harness no acepta ese estado",

        (L::En, K::FailoverSwitched) => {
            "{from} could not serve the prompt ({reason}); it was resent to {to}, which the session uses from now on"
        }
        (L::Ko, K::FailoverSwitched) => {
            "{from}이 요청을 처리하지 못해 ({reason}) {to}(으)로 다시 전송했으며 이후 이 세션에서 계속 사용합니다"
        }
        (L::Jp, K::FailoverSwitched) => {
            "{from} がリクエストを処理できなかったため（{reason}）、{to} に再送しました。以降このセッションではそちらを使用します"
        }
        (L::Zh, K::FailoverSwitched) => "{from} 无法处理请求（{reason}）；已重新发送至 {to}，此会话后续将使用该提供方",
        (L::Es, K::FailoverSwitched) => {
            "{from} no pudo atender la solicitud ({reason}); se reenvió a {to}, que la sesión usará de ahora en adelante"
        }

        (L::En, K::MouseReleaseRefused) => "mouse: the terminal did not take the release sequence",
        (L::Ko, K::MouseReleaseRefused) => "마우스: 터미널이 마우스 해제 시퀀스를 받아들이지 않았습니다",
        (L::Jp, K::MouseReleaseRefused) => "マウス: ターミナルがマウス解除シーケンスを受け付けませんでした",
        (L::Zh, K::MouseReleaseRefused) => "鼠标：终端未接受鼠标释放序列",
        (L::Es, K::MouseReleaseRefused) => "ratón: el terminal no aceptó la secuencia de liberación",

        (L::En, K::LanguageChanged) => "language: {value} ({source})",
        (L::Ko, K::LanguageChanged) => "언어: {value} ({source})",
        (L::Jp, K::LanguageChanged) => "言語: {value} ({source})",
        (L::Zh, K::LanguageChanged) => "语言：{value}（{source}）",
        (L::Es, K::LanguageChanged) => "idioma: {value} ({source})",
    };
    Some(text)
}

/// Format a structured `/mcp` reply in `lang`, preserving exact English
/// wording for `Language::En`.
pub fn format_mcp_report(lang: Language, report: &McpReport) -> String {
    let s = |key| super::session(lang, key);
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
        Some(key) => std::borrow::Cow::Borrowed(super::session(lang, key)),
        None => std::borrow::Cow::Borrowed(reason),
    }
}

/// Localize standard disconnect banner sentences while preserving custom or
/// server-supplied messages verbatim.
pub fn localize_disconnect_reason(lang: Language, message: &str) -> String {
    match message {
        "the harness connection closed" => super::session(lang, SessionKey::DisconnectConnectionClosed).to_string(),
        "the harness bridge stopped" => super::session(lang, SessionKey::DisconnectBridgeStopped).to_string(),
        other => match other.strip_prefix("the event stream ended: ") {
            Some(detail) => super::session(lang, SessionKey::DisconnectEventStreamEnded).replace("{error}", detail),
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
    let s = |key| super::session(lang, key);
    let unknown = super::action(lang, ActionKey::StatsUnknown);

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
    let s = |key| super::session(lang, key);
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
