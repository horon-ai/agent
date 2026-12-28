//! What the adapter says for a command typed in Tern.

use horon_agent_tool_types::Language;

#[derive(Clone, Copy)]
pub(super) enum Text {
    AllCommands,
    Choose,
    Enter,
    Cancelled,
    TerminalOnly,
    Clear,
    Queue,
    ContextCleared,
    Renamed,
    OpenedTab,
    OpenWith,
    NoSessions,
    NoArchived,
    Restored,
    NoJobs,
    JobStop,
    JobKeep,
    JobStopping,
    NoTodos,
    NoChanges,
    NothingStaged,
    CommitMessage,
    StagedMoved,
    NoLinks,
    NoArtifacts,
    NoUsage,
    NothingToRetry,
    Exported,
}

impl Text {
    pub(super) fn say(self, lang: Language) -> &'static str {
        let [en, ko, jp, zh, es] = match self {
            Self::AllCommands => [
                "show every command and run the one you pick",
                "모든 명령을 한 목록으로 보고 고른 명령을 실행합니다",
                "すべてのコマンドを一覧し、選んだものを実行します",
                "列出所有命令并运行所选命令",
                "muestra todos los comandos y ejecuta el que elijas",
            ],
            Self::Choose => [
                "Choose for {cmd}",
                "{cmd}에 쓸 값을 고르세요",
                "{cmd} の値を選んでください",
                "为 {cmd} 选择",
                "Elige para {cmd}",
            ],
            Self::Enter => [
                "Type {hint} for {cmd}",
                "{cmd}에 필요한 값을 입력하세요: {hint}",
                "{cmd} に必要な値を入力してください: {hint}",
                "为 {cmd} 输入 {hint}",
                "Escribe {hint} para {cmd}",
            ],
            Self::Cancelled => [
                "Nothing was changed.",
                "바꾼 내용이 없습니다.",
                "変更はありません。",
                "未做任何更改。",
                "No se cambió nada.",
            ],
            Self::TerminalOnly => [
                "{cmd} needs Horon's terminal screen. Open this session there with `{open}`.",
                "{cmd}는 Horon 터미널 화면에서만 동작합니다. `{open}`으로 이 세션을 여세요.",
                "{cmd} は Horon のターミナル画面でのみ使えます。`{open}` でこのセッションを開いてください。",
                "{cmd} 只能在 Horon 终端界面中使用。用 `{open}` 打开此会话。",
                "{cmd} solo funciona en la pantalla de terminal de Horon. Abre esta sesión con `{open}`.",
            ],
            Self::Clear => [
                "Tern keeps the transcript on screen. `/clear-context` gives the model a fresh start here, and `/new` opens a new chat.",
                "Tern은 대화 내용을 화면에 유지합니다. 모델 컨텍스트만 비우려면 `/clear-context`, 새 대화는 `/new`를 쓰세요.",
                "Tern は会話を画面に残します。モデルのコンテキストだけを消すには `/clear-context`、新しい会話は `/new` を使ってください。",
                "Tern 会保留屏幕上的对话。用 `/clear-context` 清空模型上下文，用 `/new` 开始新对话。",
                "Tern mantiene la conversación en pantalla. `/clear-context` reinicia el contexto del modelo y `/new` abre otro chat.",
            ],
            Self::Queue => [
                "Tern holds messages sent during a turn above the composer, where you can edit or remove them.",
                "작업 중에 보낸 메시지는 Tern 입력창 위에 쌓입니다. 거기서 고치거나 지울 수 있습니다.",
                "作業中に送ったメッセージは Tern の入力欄の上に並び、そこで編集や削除ができます。",
                "运行期间发送的消息会排在 Tern 输入框上方，可在那里编辑或删除。",
                "Tern guarda los mensajes enviados durante un turno sobre el editor; ahí puedes editarlos o quitarlos.",
            ],
            Self::ContextCleared => [
                "The model starts fresh from the next message. The saved conversation stays.",
                "다음 메시지부터 모델이 새 컨텍스트로 시작합니다. 저장된 대화는 그대로입니다.",
                "次のメッセージからモデルは新しいコンテキストで始まります。保存済みの会話は残ります。",
                "从下一条消息起模型使用全新上下文。已保存的对话保留。",
                "El modelo empieza de cero desde el próximo mensaje. La conversación guardada se conserva.",
            ],
            Self::Renamed => [
                "Session renamed to {name}.",
                "세션 이름을 {name}(으)로 바꿨습니다.",
                "セッション名を {name} に変更しました。",
                "会话已重命名为 {name}。",
                "Sesión renombrada a {name}.",
            ],
            Self::OpenedTab => [
                "Opened `{id}` in a new Tern tab.",
                "새 Tern 탭에서 `{id}` 세션을 열었습니다.",
                "新しい Tern タブで `{id}` を開きました。",
                "已在新的 Tern 标签页中打开 `{id}`。",
                "Se abrió `{id}` en una pestaña nueva de Tern.",
            ],
            Self::OpenWith => [
                "Open it with `{open}`.",
                "`{open}`으로 열 수 있습니다.",
                "`{open}` で開けます。",
                "用 `{open}` 打开。",
                "Ábrela con `{open}`.",
            ],
            Self::NoSessions => [
                "No other saved session in this directory.",
                "이 디렉터리에 저장된 다른 세션이 없습니다.",
                "このディレクトリに保存済みの別セッションはありません。",
                "此目录中没有其他已保存的会话。",
                "No hay otra sesión guardada en este directorio.",
            ],
            Self::NoArchived => [
                "No archived session in this directory.",
                "이 디렉터리에 보관된 세션이 없습니다.",
                "このディレクトリにアーカイブ済みセッションはありません。",
                "此目录中没有已归档的会话。",
                "No hay sesiones archivadas en este directorio.",
            ],
            Self::Restored => [
                "Restored `{id}`.",
                "`{id}` 세션을 복원했습니다.",
                "`{id}` を復元しました。",
                "已恢复 `{id}`。",
                "Se restauró `{id}`.",
            ],
            Self::NoJobs => [
                "No background work is running.",
                "실행 중인 백그라운드 작업이 없습니다.",
                "実行中のバックグラウンド作業はありません。",
                "没有正在运行的后台任务。",
                "No hay trabajo en segundo plano.",
            ],
            Self::JobStop => ["Stop", "중지", "停止", "停止", "Detener"],
            Self::JobKeep => [
                "Leave everything running",
                "모두 그대로 두기",
                "すべて実行したままにする",
                "全部保持运行",
                "Dejar todo en marcha",
            ],
            Self::JobStopping => [
                "Stopping `{id}`.",
                "`{id}` 작업을 중지합니다.",
                "`{id}` を停止します。",
                "正在停止 `{id}`。",
                "Deteniendo `{id}`.",
            ],
            Self::NoTodos => [
                "This session has no to-do list.",
                "이 세션에는 할 일 목록이 없습니다.",
                "このセッションには ToDo リストがありません。",
                "此会话没有待办列表。",
                "Esta sesión no tiene lista de tareas.",
            ],
            Self::NoChanges => [
                "The workspace has no changes.",
                "워크스페이스에 변경 사항이 없습니다.",
                "ワークスペースに変更はありません。",
                "工作区没有更改。",
                "El workspace no tiene cambios.",
            ],
            Self::NothingStaged => [
                "Nothing is staged. Stage files with `git add` first.",
                "staged 변경이 없습니다. 먼저 `git add`로 파일을 올리세요.",
                "staged の変更がありません。先に `git add` してください。",
                "没有 staged 的更改。请先运行 `git add`。",
                "No hay nada staged. Usa `git add` primero.",
            ],
            Self::CommitMessage => [
                "Commit exactly these staged changes. Nothing is pushed.",
                "아래 staged 변경만 commit합니다. push하지 않습니다.",
                "次の staged 変更だけを commit します。push はしません。",
                "仅 commit 以下 staged 更改，不会 push。",
                "Hace commit solo de estos cambios staged. No hace push.",
            ],
            Self::StagedMoved => [
                "The staged set changed while you were reviewing it, so nothing was committed. Run `/commit` again.",
                "검토하는 동안 staged 변경이 달라져 commit하지 않았습니다. `/commit`을 다시 실행하세요.",
                "確認中に staged の内容が変わったため commit しませんでした。`/commit` をもう一度実行してください。",
                "审阅期间 staged 内容已变化，未 commit。请重新运行 `/commit`。",
                "Lo staged cambió durante la revisión, así que no se hizo commit. Ejecuta `/commit` otra vez.",
            ],
            Self::NoLinks => [
                "No links in the recent answers.",
                "최근 답변에 링크가 없습니다.",
                "最近の回答にリンクはありません。",
                "最近的回复中没有链接。",
                "No hay enlaces en las respuestas recientes.",
            ],
            Self::NoArtifacts => [
                "This session has no saved artifacts.",
                "이 세션에 보관된 산출물이 없습니다.",
                "このセッションに保存済みの成果物はありません。",
                "此会话没有保存的产物。",
                "Esta sesión no tiene artefactos guardados.",
            ],
            Self::NoUsage => [
                "No token usage is recorded for this session yet.",
                "이 세션에 기록된 토큰 사용량이 아직 없습니다.",
                "このセッションのトークン使用量はまだ記録されていません。",
                "此会话尚无 token 用量记录。",
                "Aún no hay uso de tokens registrado en esta sesión.",
            ],
            Self::NothingToRetry => [
                "The last turn did not fail, so there is nothing to retry.",
                "마지막 턴이 실패하지 않아 다시 시도할 것이 없습니다.",
                "最後のターンは失敗していないため、再試行するものはありません。",
                "上一轮没有失败，无需重试。",
                "El último turno no falló; no hay nada que reintentar.",
            ],
            Self::Exported => [
                "Saved the transcript to `{path}`.",
                "대화를 `{path}`에 저장했습니다.",
                "会話を `{path}` に保存しました。",
                "对话已保存到 `{path}`。",
                "La conversación se guardó en `{path}`.",
            ],
        };
        match lang {
            Language::En => en,
            Language::Ko => ko,
            Language::Jp => jp,
            Language::Zh => zh,
            Language::Es => es,
        }
    }

    /// The sentence with `{key}` replaced by `value`.
    pub(super) fn with(self, lang: Language, key: &str, value: &str) -> String {
        self.say(lang).replace(&format!("{{{key}}}"), value)
    }
}
