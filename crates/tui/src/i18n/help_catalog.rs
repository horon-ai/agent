//! Five-language descriptions for `/help`, `/keys`, built-in slash commands,
//! and harness runtime commands.

use crate::keys::ids;
use horon_agent_tool_types::Language;

pub fn lookup_local(lang: Language, name: &str) -> Option<&'static str> {
    use Language as L;
    let value = match (lang, name) {
        (L::En, "archived") => "list archived sessions in this directory; Enter restores one",
        (L::Ko, "archived") => "이 디렉터리의 보관된 세션 목록을 보고 Enter로 복원합니다",
        (L::Jp, "archived") => "このディレクトリのアーカイブ済みセッション一覧を表示し、Enter で復元します",
        (L::Zh, "archived") => "列出当前目录的已归档会话，按 Enter 恢复",
        (L::Es, "archived") => "lista sesiones archivadas en este directorio; Enter restaura una",

        (L::En, "artifact") => {
            "open a retained artifact of this session by id in $VISUAL or $EDITOR, as a private copy"
        }
        (L::Ko, "artifact") => "이 세션의 보관 산출물을 id로 $VISUAL 또는 $EDITOR에서 엽니다",
        (L::Jp, "artifact") => "このセッションの保存済み成果物を ID 指定で $VISUAL/$EDITOR で開きます",
        (L::Zh, "artifact") => "按 id 在 $VISUAL 或 $EDITOR 中打开当前会话的产物副本",
        (L::Es, "artifact") => "abre un artefacto de esta sesión por id en $VISUAL o $EDITOR",

        (L::En, "clear") => "clear only the transcript pane",
        (L::Ko, "clear") => "대화창 화면만 비웁니다",
        (L::Jp, "clear") => "会話ログ表示のみをクリアします",
        (L::Zh, "clear") => "仅清空当前对话视图",
        (L::Es, "clear") => "limpia solo el panel de conversación",

        (L::En, "clear-context") => "start fresh model context and keep the saved conversation",
        (L::Ko, "clear-context") => "저장된 대화는 유지하고 새 모델 컨텍스트를 시작합니다",
        (L::Jp, "clear-context") => "保存済み会話を残したままモデルコンテキストを初期化します",
        (L::Zh, "clear-context") => "保留已保存对话并开启全新模型上下文",
        (L::Es, "clear-context") => "inicia un nuevo contexto del modelo conservando la conversación",

        (L::En, "commit") => "review the staged set and commit exactly it after a second line; never pushes",
        (L::Ko, "commit") => "staged 변경을 검토하고 확인 후 commit합니다 (push하지 않음)",
        (L::Jp, "commit") => "staged の変更を確認し、再確認後に commit します (push はしません)",
        (L::Zh, "commit") => "审阅 staged 变更并在确认后 commit（不会 push）",
        (L::Es, "commit") => "revisa los cambios staged y hace commit tras confirmar; nunca hace push",

        (L::En, "compact") => "summarize older model context and keep the saved conversation",
        (L::Ko, "compact") => "이전 모델 컨텍스트를 요약하고 저장된 대화는 유지합니다",
        (L::Jp, "compact") => "古いモデルコンテキストを要約し、保存済み会話は維持します",
        (L::Zh, "compact") => "压缩摘要较早的模型上下文并保留已保存对话",
        (L::Es, "compact") => "resume el contexto antiguo del modelo conservando la conversación",

        (L::En, "copy") => "copy a recent answer or code block to the terminal clipboard, or list them",
        (L::Ko, "copy") => "최근 답변이나 코드 블록을 클립보드로 복사하거나 목록을 봅니다",
        (L::Jp, "copy") => "最近の回答やコードブロックをクリップボードへコピー、または一覧表示します",
        (L::Zh, "copy") => "复制最近的回复或代码块到剪贴板，或列出它们",
        (L::Es, "copy") => "copia una respuesta o bloque de código reciente al portapapeles, o los lista",

        (L::En, "diff") => "show the staged and unstaged changes in the session's workspace",
        (L::Ko, "diff") => "세션 워크스페이스의 staged 및 unstaged git diff를 표시합니다",
        (L::Jp, "diff") => "ワークスペースの staged と unstaged の git diff を表示します",
        (L::Zh, "diff") => "显示当前工作区中 staged 与 unstaged 的 git diff",
        (L::Es, "diff") => "muestra los cambios staged y unstaged en el workspace de la sesión",

        (L::En, "effort") => "set the reasoning effort, or pick one from the ladder",
        (L::Ko, "effort") => "추론 강도를 설정하거나 목록에서 선택합니다",
        (L::Jp, "effort") => "推論強度を設定するか一覧から選択します",
        (L::Zh, "effort") => "设置推理深度或从列表中选择",
        (L::Es, "effort") => "ajusta el nivel de razonamiento o elige uno de la lista",

        (L::En, "exit") => "leave, the same as /quit",
        (L::Ko, "exit") => "종료 (/quit과 동일)",
        (L::Jp, "exit") => "終了 (/quit と同じ)",
        (L::Zh, "exit") => "退出（与 /quit 相同）",
        (L::Es, "exit") => "salir, igual que /quit",

        (L::En, "export") => "write this session's transcript as a standalone offline HTML report (/export <path>)",
        (L::Ko, "export") => "이 세션 대화를 독립 오프라인 HTML 파일로 내보냅니다 (/export <path>)",
        (L::Jp, "export") => "このセッションの会話をオフライン HTML レポートとして出力します (/export <path>)",
        (L::Zh, "export") => "将当前会话导出为独立离线 HTML 报告 (/export <path>)",
        (L::Es, "export") => "exporta esta conversación a un informe HTML sin conexión (/export <path>)",

        (L::En, "fork") => "start a separate session from a saved history point",
        (L::Ko, "fork") => "저장된 대화 시점에서 별도 세션을 분기합니다",
        (L::Jp, "fork") => "保存済みの履歴ポイントから別セッションを分岐します",
        (L::Zh, "fork") => "从已保存的历史节点分支出独立会话",
        (L::Es, "fork") => "crea una sesión aparte desde un punto del historial",

        (L::En, "help") => "list the commands and the keys in force",
        (L::Ko, "help") => "명령어 목록과 현재 적용 중인 단축키를 표시합니다",
        (L::Jp, "help") => "コマンド一覧と現在のキー割り当てを表示します",
        (L::Zh, "help") => "列出可用命令与当前生效的快捷键",
        (L::Es, "help") => "lista los comandos y los atajos activos",

        (L::En, "jobs") => "list the background work this session is running, and cancel a terminal",
        (L::Ko, "jobs") => "실행 중인 백그라운드 작업 목록을 보고 터미널 작업을 취소합니다",
        (L::Jp, "jobs") => "実行中のバックグラウンド作業を一覧表示し、端末ジョブをキャンセルします",
        (L::Zh, "jobs") => "列出当前会话的后台任务并可取消终端任务",
        (L::Es, "jobs") => "lista trabajos en segundo plano de la sesión y permite cancelarlos",

        (L::En, "keys") => "list the keys in force and what each does",
        (L::Ko, "keys") => "현재 적용 중인 단축키와 각 기능을 표시합니다",
        (L::Jp, "keys") => "現在のキー割り当てと各動作を一覧表示します",
        (L::Zh, "keys") => "列出当前生效的快捷键及其功能",
        (L::Es, "keys") => "lista las teclas activas y qué hace cada una",

        (L::En, "language") => {
            "pick the TUI language, or set UI and reply languages separately with /language ui and /language reply"
        }
        (L::Ko, "language") => {
            "TUI 언어를 선택하거나 /language ui와 /language reply로 화면과 답변 언어를 따로 설정합니다"
        }
        (L::Jp, "language") => "TUI の言語を選択するか、/language ui と /language reply で別々に設定します",
        (L::Zh, "language") => "选择 TUI 语言，或使用 /language ui 和 /language reply 分别设置界面和回复语言",
        (L::Es, "language") => {
            "elige el idioma de la TUI o separa interfaz y respuestas con /language ui y /language reply"
        }

        (L::En, "links") => "list the http(s) links in recent answers and open one",
        (L::Ko, "links") => "최근 답변의 http(s) 링크 목록을 보고 엽니다",
        (L::Jp, "links") => "最近の回答内の http(s) リンクを一覧表示して開きます",
        (L::Zh, "links") => "列出最近回复中的 http(s) 链接并打开",
        (L::Es, "links") => "lista los enlaces http(s) en respuestas recientes y abre uno",

        (L::En, "live") => {
            "opt-in real-time voice session adapter (consent, start, talk, end, stop, reconnect, leave, status)"
        }
        (L::Ko, "live") => "실시간 음성 세션 어댑터 제어 (consent, start, talk, end, stop, reconnect, leave, status)",
        (L::Jp, "live") => "リアルタイム音声アダプタ制御 (consent, start, talk, end, stop, reconnect, leave, status)",
        (L::Zh, "live") => "实时语音会话适配器控制 (consent, start, talk, end, stop, reconnect, leave, status)",
        (L::Es, "live") => "adaptador de voz en vivo (consent, start, talk, end, stop, reconnect, leave, status)",

        (L::En, "mcp") => "list trusted MCP servers or connect to one with /mcp probe <server>",
        (L::Ko, "mcp") => "신뢰된 MCP 서버 목록을 보거나 /mcp probe <server>로 연결을 확인합니다",
        (L::Jp, "mcp") => "信頼済み MCP サーバー一覧、または /mcp probe <server> で接続確認します",
        (L::Zh, "mcp") => "列出受信任的 MCP 服务器或用 /mcp probe <server> 测试连接",
        (L::Es, "mcp") => "lista servidores MCP confiables o prueba uno con /mcp probe <server>",

        (L::En, "model") => "pick a model, or switch with /model <name>",
        (L::Ko, "model") => "모델을 목록에서 고르거나 /model <name>으로 전환합니다",
        (L::Jp, "model") => "モデルを選択するか /model <name> で切り替えます",
        (L::Zh, "model") => "从列表选择模型，或用 /model <name> 切换",
        (L::Es, "model") => "elige un modelo o cámbialo con /model <name>",

        (L::En, "new") => "start a new session in this directory",
        (L::Ko, "new") => "현재 디렉터리에서 새 세션을 시작합니다",
        (L::Jp, "new") => "このディレクトリで新しいセッションを開始します",
        (L::Zh, "new") => "在当前目录开启新会话",
        (L::Es, "new") => "inicia una nueva sesión en este directorio",

        (L::En, "note") => "note, list or remove a local note on a transcript message",
        (L::Ko, "note") => "대화 메시지에 로컬 메모를 추가·조회·삭제합니다",
        (L::Jp, "note") => "会話メッセージにローカルメモを追加・一覧・削除します",
        (L::Zh, "note") => "在对话消息上添加、查看或删除本地备注",
        (L::Es, "note") => "añade, lista o elimina una nota local en un mensaje",

        (L::En, "pin") => "keep a session at the top of the list, or pin the attached one",
        (L::Ko, "pin") => "세션을 목록 상단에 고정하거나 현재 세션을 고정합니다",
        (L::Jp, "pin") => "セッションを一覧の先頭に固定します",
        (L::Zh, "pin") => "将指定或当前会话置顶",
        (L::Es, "pin") => "fija una sesión o la sesión actual arriba de la lista",

        (L::En, "queue") => "edit, remove or reorder the messages waiting for the turn to end",
        (L::Ko, "queue") => "현재 턴 완료를 기다리는 대기 메시지를 편집·삭제·정렬합니다",
        (L::Jp, "queue") => "ターン終了待ちのキュー内メッセージを編集・削除・並び替えます",
        (L::Zh, "queue") => "编辑、移除或重排等待当前回合结束的排队消息",
        (L::Es, "queue") => "edita, quita o reordena los mensajes en espera",

        (L::En, "quit") => "leave",
        (L::Ko, "quit") => "종료",
        (L::Jp, "quit") => "終了",
        (L::Zh, "quit") => "退出",
        (L::Es, "quit") => "salir",

        (L::En, "record") => "record the conversation to a local file, or stop (stop, status)",
        (L::Ko, "record") => "대화를 로컬 파일로 녹화하거나 중지합니다 (stop, status)",
        (L::Jp, "record") => "会話をローカルファイルに記録または停止します (stop, status)",
        (L::Zh, "record") => "将对话录制到本地文件或停止录制 (stop, status)",
        (L::Es, "record") => "graba la conversación en un archivo local o detiene (stop, status)",

        (L::En, "rename") => "save a title for the current session",
        (L::Ko, "rename") => "현재 세션의 제목을 저장합니다",
        (L::Jp, "rename") => "現在のセッションにタイトルを保存します",
        (L::Zh, "rename") => "为当前会话保存标题",
        (L::Es, "rename") => "guarda un título para la sesión actual",

        (L::En, "replay") => "play a recorded conversation (path), or the newest one; esc/q stops",
        (L::Ko, "replay") => "녹화된 대화를 재생합니다 (path), esc 또는 q로 중지",
        (L::Jp, "replay") => "記録された会話を再生します (path)、esc または q で停止",
        (L::Zh, "replay") => "回放已录制的对话或最新录制 (path)，按 esc/q 停止",
        (L::Es, "replay") => "reproduce una conversación grabada (path); esc o q detiene",

        (L::En, "resume") => "pick a main session or resume any session by ID",
        (L::Ko, "resume") => "메인 세션을 선택하거나 ID로 세션을 다시 엽니다",
        (L::Jp, "resume") => "メインセッションを選ぶか、ID でセッションを再開します",
        (L::Zh, "resume") => "选择主会话，或通过 ID 恢复会话",
        (L::Es, "resume") => "elige una sesión principal o reanuda una sesión por ID",

        (L::En, "retry") => "continue the last failed turn of this session, keeping its one prompt",
        (L::Ko, "retry") => "이 세션에서 마지막으로 실패한 턴을 다시 시도합니다",
        (L::Jp, "retry") => "このセッションで最後に失敗したターンを再試行します",
        (L::Zh, "retry") => "重试当前会话中最近一次失败的回合",
        (L::Es, "retry") => "reintenta el último turno fallido de esta sesión",

        (L::En, "session") => {
            "show this session's id, title, folder, model, messages and tokens; /session delete removes it and starts a new one"
        }
        (L::Ko, "session") => {
            "세션 ID·제목·폴더·모델·메시지·토큰 정보를 표시합니다 (/session delete로 삭제 후 새 세션)"
        }
        (L::Jp, "session") => {
            "セッションの ID・題名・フォルダ・モデル・トークン詳細を表示します (/session delete で削除)"
        }
        (L::Zh, "session") => "显示当前会话的 id、标题、目录、模型与 token 详情（/session delete 删除并新建）",
        (L::Es, "session") => "muestra detalles de la sesión; /session delete la borra y abre una nueva",

        (L::En, "settings") => "open the settings screen",
        (L::Ko, "settings") => "설정 화면을 엽니다",
        (L::Jp, "settings") => "設定画面を開きます",
        (L::Zh, "settings") => "打开设置界面",
        (L::Es, "settings") => "abre la pantalla de configuración",

        (L::En, "side") => {
            "ask a read-only side session about this conversation (also /btw; --at <id> forks before a stored message), then esc back"
        }
        (L::Ko, "side") => "현재 대화에 대해 읽기 전용 보조 세션으로 질문합니다 (/btw 별칭, --at <id> 지원)",
        (L::Jp, "side") => "この会話について読み取り専用のサイドセッションで質問します (/btw 別名、--at <id> 対応)",
        (L::Zh, "side") => "向只读侧边会话就当前对话提问（别名 /btw，支持 --at <id>），按 esc 返回",
        (L::Es, "side") => "haz una pregunta en una sesión secundaria de solo lectura (/btw, --at <id>)",

        (L::En, "skills") => "list the skills the harness reports, and put one in the draft",
        (L::Ko, "skills") => "사용 가능한 skill 목록을 보고 입력창에 삽입합니다",
        (L::Jp, "skills") => "利用可能な skill 一覧を表示し、入力欄に挿入します",
        (L::Zh, "skills") => "列出可用 skill 并插入到输入框",
        (L::Es, "skills") => "lista los skills disponibles e inserta uno en el borrador",

        (L::En, "stats") => "show the attached session's recorded token usage",
        (L::Ko, "stats") => "현재 세션의 기록된 토큰 사용량을 표시합니다",
        (L::Jp, "stats") => "現在のセッションの記録済みトークン使用量を表示します",
        (L::Zh, "stats") => "显示当前会话的已记录 token 用量",
        (L::Es, "stats") => "muestra el uso de tokens registrado en la sesión actual",

        (L::En, "swarm") => "list this session's swarm children and the parent it returns to, and attach to one",
        (L::Ko, "swarm") => "이 세션의 swarm 하위·상위 세션 목록을 보고 연결합니다",
        (L::Jp, "swarm") => "このセッションの swarm 子・親セッションを一覧表示して接続します",
        (L::Zh, "swarm") => "列出当前会话的 swarm 子会话与父会话并可切换连接",
        (L::Es, "swarm") => "lista los hijos y el padre swarm de esta sesión y conecta a uno",

        (L::En, "switch") => "switch the model, or pick one from the list (same as /model)",
        (L::Ko, "switch") => "모델을 전환하거나 목록에서 선택합니다 (/model과 동일)",
        (L::Jp, "switch") => "モデルを切り替えるか一覧から選択します (/model と同じ)",
        (L::Zh, "switch") => "切换模型或从列表选择（与 /model 相同）",
        (L::Es, "switch") => "cambia el modelo o elige uno de la lista (igual que /model)",

        (L::En, "timezone") => "switch timezone (auto or IANA name like Asia/Seoul), or pick one from the catalog",
        (L::Ko, "timezone") => "시간대를 전환하거나(auto 또는 Asia/Seoul 같은 IANA 이름) 목록에서 선택합니다",
        (L::Jp, "timezone") => "タイムゾーンを切り替えるか (auto または Asia/Seoul などの IANA 名)、一覧から選択します",
        (L::Zh, "timezone") => "切换时区（auto 或 Asia/Seoul 等 IANA 名称），或从列表中选择",
        (L::Es, "timezone") => "cambia la zona horaria (auto o nombre IANA como Asia/Seoul) o elige una de la lista",

        (L::En, "todo") => "show every todo in the session and mark one done, open or cancelled",
        (L::Ko, "todo") => "세션의 모든 할 일을 보고 완료·진행·취소로 표시합니다",
        (L::Jp, "todo") => "セッション内の Todo を一覧表示し、完了・再開・キャンセルを切り替えます",
        (L::Zh, "todo") => "查看会话中的全部待办并标记完成、重开或取消",
        (L::Es, "todo") => "muestra las tareas pendientes de la sesión y cambia su estado",

        (L::En, "tools") => "browse the current session's enabled tools without running them",
        (L::Ko, "tools") => "현재 세션에서 활성화된 도구 목록을 실행 없이 둘러봅니다",
        (L::Jp, "tools") => "現在のセッションで有効なツール一覧を実行せずに確認します",
        (L::Zh, "tools") => "浏览当前会话已启用的工具（不执行）",
        (L::Es, "tools") => "explora las herramientas habilitadas en la sesión sin ejecutarlas",

        (L::En, "unpin") => "take a session out of the pinned group",
        (L::Ko, "unpin") => "세션의 상단 고정을 해제합니다",
        (L::Jp, "unpin") => "セッションのピン留めを解除します",
        (L::Zh, "unpin") => "取消会话置顶",
        (L::Es, "unpin") => "desfija una sesión del grupo fijado",

        (L::En, "update") => "install the latest release and keep open sessions connected",
        (L::Ko, "update") => "열린 세션의 연결을 유지하면서 최신 버전을 설치합니다",
        (L::Jp, "update") => "接続中のセッションを維持したまま最新版をインストールします",
        (L::Zh, "update") => "安装最新版本并保持现有会话的连接",
        (L::Es, "update") => "instala la última versión sin desconectar las sesiones abiertas",

        (L::En, "voice") => "on-device speech input and playback (consent, stop, cancel, say, read, status)",
        (L::Ko, "voice") => "온디바이스 음성 입력 및 재생 (consent, stop, cancel, say, read, status)",
        (L::Jp, "voice") => "オンデバイス音声入力と再生 (consent, stop, cancel, say, read, status)",
        (L::Zh, "voice") => "本地语音输入与朗读 (consent, stop, cancel, say, read, status)",
        (L::Es, "voice") => "entrada y reproducción de voz local (consent, stop, cancel, say, read, status)",

        _ => return None,
    };
    Some(value)
}

pub fn lookup_harness(lang: Language, name: &str) -> Option<&'static str> {
    use Language as L;
    let value = match (lang, name) {
        (L::En, "advisor") => "show the session advisor, or turn it on or off with /advisor on|off",
        (L::Ko, "advisor") => "세션 advisor 상태를 보거나 /advisor on|off로 켜고 끕니다",
        (L::Jp, "advisor") => "セッション advisor を表示、または /advisor on|off で切り替えます",
        (L::Zh, "advisor") => "查看会话 advisor 或使用 /advisor on|off 开关",
        (L::Es, "advisor") => "muestra o activa/desactiva advisor con /advisor on|off",

        (L::En, "agents") => "list the agent models, and switch one for this session or every session",
        (L::Ko, "agents") => "에이전트별 모델을 보고 세션 또는 전역 모델을 변경합니다",
        (L::Jp, "agents") => "エージェントモデル一覧を表示し、セッションまたは全体設定を変更します",
        (L::Zh, "agents") => "列出代理模型并为当前或全部会话切换",
        (L::Es, "agents") => "lista modelos de agentes y cambia uno en la sesión o globalmente",

        (L::En, "auth") => "show the login status and the provider profiles",
        (L::Ko, "auth") => "로그인 상태와 프로바이더 프로필을 표시합니다",
        (L::Jp, "auth") => "ログイン状態とプロバイダプロファイルを表示します",
        (L::Zh, "auth") => "显示登录状态和提供方配置",
        (L::Es, "auth") => "muestra el estado de acceso y los perfiles de proveedor",

        (L::En, "autojudge") => "turn the automatic judge on or off",
        (L::Ko, "autojudge") => "자동 judge 기능을 켜거나 끕니다",
        (L::Jp, "autojudge") => "自動 judge をオン・オフします",
        (L::Zh, "autojudge") => "开启或关闭自动 judge",
        (L::Es, "autojudge") => "activa o desactiva el judge automático",

        (L::En, "autoreview") => "review the files after each turn that changed some",
        (L::Ko, "autoreview") => "파일을 고친 턴이 끝날 때마다 그 파일을 리뷰합니다",
        (L::Jp, "autoreview") => "ファイルを変更したターンの後に、そのファイルをレビューします",
        (L::Zh, "autoreview") => "每次修改文件的回合结束后审查这些文件",
        (L::Es, "autoreview") => "revisa los archivos tras cada turno que los cambió",

        (L::En, "context") => "show what is filling the context window",
        (L::Ko, "context") => "컨텍스트 창을 차지하는 항목 구성을 표시합니다",
        (L::Jp, "context") => "コンテキストウィンドウの内訳を表示します",
        (L::Zh, "context") => "显示上下文窗口的占用构成",
        (L::Es, "context") => "muestra qué ocupa la ventana de contexto",

        (L::En, "dirs") => "list the session's extra workspace directories, or add and remove one",
        (L::Ko, "dirs") => "세션의 추가 워크스페이스 디렉터리를 조회·추가·제거합니다",
        (L::Jp, "dirs") => "セッションの追加ワークスペースディレクトリを一覧・追加・削除します",
        (L::Zh, "dirs") => "查看、添加或移除会话的额外工作区目录",
        (L::Es, "dirs") => "lista, agrega o quita directorios adicionales del workspace",

        (L::En, "continue") | (L::En, "resume_all") => "resume every paused session",
        (L::Ko, "continue") | (L::Ko, "resume_all") => "일시 중지된 모든 세션을 재개합니다",
        (L::Jp, "continue") | (L::Jp, "resume_all") => "一時停止中のすべてのセッションを再開します",
        (L::Zh, "continue") | (L::Zh, "resume_all") => "恢复所有已暂停的会话",
        (L::Es, "continue") | (L::Es, "resume_all") => "reanuda todas las sesiones en pausa",

        (L::En, "fast") => "switch the provider's fast (priority) service tier",
        (L::Ko, "fast") => "프로바이더의 빠른(priority) 서비스 티어를 전환합니다",
        (L::Jp, "fast") => "プロバイダの高速(priority)サービスティアを切り替えます",
        (L::Zh, "fast") => "切换提供方的快速（priority）服务层级",
        (L::Es, "fast") => "cambia el nivel de servicio rápido (priority) del proveedor",

        (L::En, "goal") => "attach a goal with /goal <token-budget> <objective>",
        (L::Ko, "goal") => "/goal <token-budget> <objective> 형식으로 목표를 설정합니다",
        (L::Jp, "goal") => "/goal <token-budget> <objective> で目標を設定します",
        (L::Zh, "goal") => "使用 /goal <token-budget> <objective> 绑定目标",
        (L::Es, "goal") => "asocia un objetivo con /goal <token-budget> <objective>",

        (L::En, "info") => "show the session, provider and usage details",
        (L::Ko, "info") => "세션, 프로바이더, 사용량 세부 정보를 표시합니다",
        (L::Jp, "info") => "セッション・プロバイダ・使用量の詳細を表示します",
        (L::Zh, "info") => "显示会话、提供方与用量详情",
        (L::Es, "info") => "muestra detalles de la sesión, proveedor y uso",

        (L::En, "irc") => "inspect or manage IRC peers and external session permissions",
        (L::Ko, "irc") => "IRC 피어와 외부 세션 통신 권한을 조회·관리합니다",
        (L::Jp, "irc") => "IRC ピアと外部セッション権限を確認・管理します",
        (L::Zh, "irc") => "查看或管理 IRC 节点与外部会话权限",
        (L::Es, "irc") => "inspecciona o gestiona pares IRC y permisos externos",

        (L::En, "initiatives") => "retired; use the goal tool to track work",
        (L::Ko, "initiatives") => "종료됨: 작업 추적에는 goal 도구를 사용하세요",
        (L::Jp, "initiatives") => "廃止済み: 作業管理には goal ツールを使用してください",
        (L::Zh, "initiatives") => "已停用；请使用 goal 工具跟踪工作",
        (L::Es, "initiatives") => "retirado; usa la herramienta goal para seguir el trabajo",

        (L::En, "judge") => "spawn a judge that checks the work against the request",
        (L::Ko, "judge") => "요청 대비 작업 결과를 검증할 judge를 실행합니다",
        (L::Jp, "judge") => "要件に対する成果を検証する judge を起動します",
        (L::Zh, "judge") => "启动 judge 按需求检查工作结果",
        (L::Es, "judge") => "lanza un judge que verifica el trabajo contra la solicitud",

        (L::En, "language") => "show or change the response language (auto, en, ko, jp, zh, es)",
        (L::Ko, "language") => "응답 언어를 확인하거나 변경합니다 (auto, en, ko, jp, zh, es)",
        (L::Jp, "language") => "応答言語を確認または変更します (auto, en, ko, jp, zh, es)",
        (L::Zh, "language") => "查看或切换回复语言 (auto, en, ko, jp, zh, es)",
        (L::Es, "language") => "muestra o cambia el idioma de respuesta (auto, en, ko, jp, zh, es)",

        (L::En, "logout") => "drop the stored provider credentials",
        (L::Ko, "logout") => "저장된 프로바이더 자격 증명을 삭제합니다",
        (L::Jp, "logout") => "保存済みのプロバイダ認証情報を削除します",
        (L::Zh, "logout") => "清除已保存的提供方凭证",
        (L::Es, "logout") => "elimina las credenciales guardadas del proveedor",

        (L::En, "memory") => "show the memory status; `memory extract` schedules an extraction",
        (L::Ko, "memory") => "메모리 상태를 표시합니다 (`memory extract`로 추출 예약)",
        (L::Jp, "memory") => "メモリ状態を表示します (`memory extract` で抽出を予約)",
        (L::Zh, "memory") => "显示记忆状态；`memory extract` 安排一次提取",
        (L::Es, "memory") => "muestra estado de memoria; `memory extract` programa una extracción",

        (L::En, "modelpreset") => "apply, save or delete named model and effort presets",
        (L::Ko, "modelpreset") => "모델·추론 노력 프리셋을 적용·저장·삭제합니다",
        (L::Jp, "modelpreset") => "モデルと推論レベルのプリセットを適用・保存・削除します",
        (L::Zh, "modelpreset") => "应用、保存或删除模型与推理强度预设",
        (L::Es, "modelpreset") => "aplica, guarda o borra preajustes de modelo y esfuerzo",

        (L::En, "trim") => "preview or apply a request-only trim of old tool results",
        (L::Ko, "trim") => "오래된 도구 결과의 요청 전용 트리밍을 미리 보거나 적용합니다",
        (L::Jp, "trim") => "古いツール結果のリクエスト限定トリムを確認・適用します",
        (L::Zh, "trim") => "预览或应用旧工具结果的仅请求裁剪",
        (L::Es, "trim") => "previsualiza o aplica recorte de resultados antiguos de herramientas",

        (L::En, "overnight") => "run the overnight work queue",
        (L::Ko, "overnight") => "야간 작업 대기열을 실행합니다",
        (L::Jp, "overnight") => "オーバーナイト作業キューを実行します",
        (L::Zh, "overnight") => "运行夜间任务队列",
        (L::Es, "overnight") => "ejecuta la cola de trabajo nocturno",

        (L::En, "persona") => "show, switch or edit the agent's persona: its name and voice",
        (L::Ko, "persona") => "에이전트 페르소나(이름과 말투)를 확인·전환·편집합니다",
        (L::Jp, "persona") => "エージェントのペルソナ（名前と口調）を表示・切替・編集します",
        (L::Zh, "persona") => "查看、切换或编辑代理的人设（名字与语气）",
        (L::Es, "persona") => "muestra, cambia o edita la persona del agente: su nombre y su voz",
        (L::En, "loop") => "repeat a prompt: /loop [10m] [x5] <prompt>; /loop lists, /loop stop ends it",
        (L::Ko, "loop") => "지시를 되풀이합니다: /loop [10m] [x5] <지시>, /loop는 목록, /loop stop은 중지",
        (L::Jp, "loop") => "指示を繰り返します: /loop [10m] [x5] <指示>、/loop で一覧、/loop stop で停止",
        (L::Zh, "loop") => "重复执行指令：/loop [10m] [x5] <指令>，/loop 列出，/loop stop 停止",
        (L::Es, "loop") => "repite una instrucción: /loop [10m] [x5] <texto>; /loop las lista, /loop stop las detiene",

        (L::En, "plan") => "enter or leave plan mode",
        (L::Ko, "plan") => "읽기 전용 계획(plan) 모드로 들어가거나 나갑니다",
        (L::Jp, "plan") => "プランモードを開始または終了します",
        (L::Zh, "plan") => "进入或退出计划模式",
        (L::Es, "plan") => "entra o sale del modo plan",

        (L::En, "observations") => "show, enable, disable or clear work and hook notes for this session",
        (L::Ko, "observations") => "이 세션의 작업·hook 관찰 기록을 조회·설정·삭제합니다",
        (L::Jp, "observations") => "このセッションの作業・hook 観察メモを表示・切替・消去します",
        (L::Zh, "observations") => "查看、开关或清除当前会话的工作与 hook 观察笔记",
        (L::Es, "observations") => "muestra, activa, desactiva o borra notas de observación",

        (L::En, "productivity") => "generate the productivity report",
        (L::Ko, "productivity") => "생산성 리포트를 생성합니다",
        (L::Jp, "productivity") => "生産性レポートを生成します",
        (L::Zh, "productivity") => "生成效率报告",
        (L::Es, "productivity") => "genera el informe de productividad",

        (L::En, "refresh_model_list") => "re-read the provider's model catalog",
        (L::Ko, "refresh_model_list") => "프로바이더의 모델 목록을 다시 불러옵니다",
        (L::Jp, "refresh_model_list") => "プロバイダのモデル一覧を再取得します",
        (L::Zh, "refresh_model_list") => "重新读取提供方的模型目录",
        (L::Es, "refresh_model_list") => "vuelve a leer el catálogo de modelos del proveedor",

        (L::En, "resources") => "show the CPU and memory share of each process this session's tools started",
        (L::Ko, "resources") => "이 세션 도구가 실행한 프로세스별 CPU·메모리 점유율을 표시합니다",
        (L::Jp, "resources") => "このセッションのツールが起動したプロセスの CPU・メモリ使用率を表示します",
        (L::Zh, "resources") => "显示当前会话工具启动的各进程 CPU 与内存占比",
        (L::Es, "resources") => "muestra uso de CPU y memoria de procesos iniciados por herramientas",

        (L::En, "remote") => "show or change the remote access settings",
        (L::Ko, "remote") => "원격 접속 설정을 확인하거나 변경합니다",
        (L::Jp, "remote") => "リモートアクセス設定を確認または変更します",
        (L::Zh, "remote") => "查看或修改远程访问设置",
        (L::Es, "remote") => "muestra o cambia la configuración de acceso remoto",

        (L::En, "review") => "review the working tree, or a pull request as #12",
        (L::Ko, "review") => "작업 트리나 PR(#12)을 다른 에이전트가 검토합니다",
        (L::Jp, "review") => "作業ツリーまたはプルリクエスト(#12)をレビューします",
        (L::Zh, "review") => "审查工作树变更或拉取请求（#12）",
        (L::Es, "review") => "revisa el árbol de trabajo o un pull request (#12)",

        (L::En, "server_reload") => "upgrade the server in place, keeping its state",
        (L::Ko, "server_reload") => "상태를 유지한 채 서버를 제자리에서 재로드합니다",
        (L::Jp, "server_reload") => "状態を保ったままサーバーをインプレース再読み込みします",
        (L::Zh, "server_reload") => "保留状态原地重载服务端",
        (L::Es, "server_reload") => "recarga el servidor en el sitio conservando su estado",

        (L::En, "subagent") => "spawn a subagent with the task given after the command",
        (L::Ko, "subagent") => "뒤에 적은 작업으로 하위 에이전트를 실행합니다",
        (L::Jp, "subagent") => "指定したタスクでサブエージェントを起動します",
        (L::Zh, "subagent") => "使用命令后的任务启动子代理",
        (L::Es, "subagent") => "lanza un subagente con la tarea indicada",

        (L::En, "subagents") => "list the subagent roles, and change their model and effort or their definitions",
        (L::Ko, "subagents") => "하위 에이전트 역할을 보고 모델·추론 강도와 정의를 변경합니다",
        (L::Jp, "subagents") => "サブエージェントの役割を表示し、モデル・推論強度や定義を変更します",
        (L::Zh, "subagents") => "列出子代理角色，并更改其模型、推理强度或定义",
        (L::Es, "subagents") => "lista los roles de subagentes y cambia su modelo, esfuerzo o definición",
        (L::En, "subagent_model") => "show or set the model subagents run on",
        (L::Ko, "subagent_model") => "하위 에이전트가 사용할 모델을 확인하거나 지정합니다",
        (L::Jp, "subagent_model") => "サブエージェントが使うモデルを確認または設定します",
        (L::Zh, "subagent_model") => "查看或设置子代理使用的模型",
        (L::Es, "subagent_model") => "muestra o define el modelo para subagentes",

        (L::En, "swarm") => "show the swarm and its members",
        (L::Ko, "swarm") => "swarm과 구성원 상태를 표시합니다",
        (L::Jp, "swarm") => "swarm とそのメンバーを表示します",
        (L::Zh, "swarm") => "显示 swarm 及其成员",
        (L::Es, "swarm") => "muestra el swarm y sus miembros",

        (L::En, "timezone") => "show or set the active IANA timezone (auto or e.g. Asia/Seoul)",
        (L::Ko, "timezone") => "활성 IANA 시간대를 확인하거나 설정합니다 (auto 또는 Asia/Seoul 등)",
        (L::Jp, "timezone") => "有効な IANA タイムゾーンを表示または設定します (auto または Asia/Seoul など)",
        (L::Zh, "timezone") => "查看或设置当前 IANA 时区（auto 或 Asia/Seoul 等）",
        (L::Es, "timezone") => "muestra o define la zona horaria IANA activa (auto o p. ej. Asia/Seoul)",

        (L::En, "transport") => "show or set the provider transport",
        (L::Ko, "transport") => "프로바이더 전송 방식을 확인하거나 설정합니다",
        (L::Jp, "transport") => "プロバイダの転送方式を確認または設定します",
        (L::Zh, "transport") => "查看或设置提供方传输方式",
        (L::Es, "transport") => "muestra o configura el transporte del proveedor",

        _ => return None,
    };
    Some(value)
}

pub fn lookup_action(lang: Language, id: &str) -> Option<&'static str> {
    use Language as L;
    let value = match (lang, id) {
        (L::En, ids::APP_SUBMIT) => "send the typed message",
        (L::Ko, ids::APP_SUBMIT) => "입력한 메시지 전송",
        (L::Jp, ids::APP_SUBMIT) => "入力したメッセージを送信",
        (L::Zh, ids::APP_SUBMIT) => "发送输入的消息",
        (L::Es, ids::APP_SUBMIT) => "enviar el mensaje escrito",

        (L::En, ids::APP_CANCEL) => "cancel the running turn, or leave when nothing is running",
        (L::Ko, ids::APP_CANCEL) => "실행 중인 턴 취소, 대기 중이면 종료",
        (L::Jp, ids::APP_CANCEL) => "実行中ターンをキャンセル、待機中なら終了",
        (L::Zh, ids::APP_CANCEL) => "取消运行中的回合，空闲时退出",
        (L::Es, ids::APP_CANCEL) => "cancelar turno activo o salir si está inactivo",

        (L::En, ids::APP_INTERRUPT) => "stop the running turn; queued messages go back to the editor",
        (L::Ko, ids::APP_INTERRUPT) => "실행 중인 턴 중단, 대기 메시지는 입력창으로 되돌림",
        (L::Jp, ids::APP_INTERRUPT) => "実行中ターンを中断、待機メッセージは入力欄へ戻す",
        (L::Zh, ids::APP_INTERRUPT) => "中断运行中的回合，排队消息退回输入框",
        (L::Es, ids::APP_INTERRUPT) => "detener el turno; los mensajes en cola vuelven al editor",

        (L::En, ids::APP_FOLLOW_UP) => "queue the draft for when the running turn ends",
        (L::Ko, ids::APP_FOLLOW_UP) => "입력을 턴이 끝난 뒤 보낼 후속 메시지로 대기",
        (L::Jp, ids::APP_FOLLOW_UP) => "入力をターン終了後に送るフォローアップとして待機",
        (L::Zh, ids::APP_FOLLOW_UP) => "将输入排队，在当前回合结束后发送",
        (L::Es, ids::APP_FOLLOW_UP) => "poner el borrador en cola para cuando termine el turno",

        (L::En, ids::APP_DEQUEUE) => "take the newest queued message back into the editor",
        (L::Ko, ids::APP_DEQUEUE) => "가장 최근 대기 메시지를 입력창으로 되돌림",
        (L::Jp, ids::APP_DEQUEUE) => "最新の待機メッセージを入力欄へ戻す",
        (L::Zh, ids::APP_DEQUEUE) => "将最新的排队消息取回输入框",
        (L::Es, ids::APP_DEQUEUE) => "devolver al editor el último mensaje en cola",

        (L::En, ids::APP_RETRY_TURN) => "continue the last failed turn",
        (L::Ko, ids::APP_RETRY_TURN) => "마지막 실패 턴 다시 이어하기",
        (L::Jp, ids::APP_RETRY_TURN) => "最後に失敗したターンを続行",
        (L::Zh, ids::APP_RETRY_TURN) => "继续上次失败的回合",
        (L::Es, ids::APP_RETRY_TURN) => "continuar el último turno fallido",

        (L::En, ids::APP_QUIT) => "leave; ctrl+d deletes at the cursor while the draft has text",
        (L::Ko, ids::APP_QUIT) => "종료 (입력 내용이 있을 때 ctrl+d는 커서 위치 삭제)",
        (L::Jp, ids::APP_QUIT) => "終了 (入力がある場合は ctrl+d でカーソル位置削除)",
        (L::Zh, ids::APP_QUIT) => "退出（有文本时 ctrl+d 删除光标处字符）",
        (L::Es, ids::APP_QUIT) => "salir; ctrl+d borra en el cursor si hay texto",

        (L::En, ids::APP_SCROLL_PAGE_UP) => "hold the transcript one page higher",
        (L::Ko, ids::APP_SCROLL_PAGE_UP) => "대화창 한 페이지 위로 스크롤",
        (L::Jp, ids::APP_SCROLL_PAGE_UP) => "会話ログを1ページ上へスクロール",
        (L::Zh, ids::APP_SCROLL_PAGE_UP) => "对话记录向上翻一页",
        (L::Es, ids::APP_SCROLL_PAGE_UP) => "subir una página en la conversación",

        (L::En, ids::APP_SCROLL_PAGE_DOWN) => "move the transcript one page back towards the end",
        (L::Ko, ids::APP_SCROLL_PAGE_DOWN) => "대화창 한 페이지 아래로 스크롤",
        (L::Jp, ids::APP_SCROLL_PAGE_DOWN) => "会話ログを1ページ下へスクロール",
        (L::Zh, ids::APP_SCROLL_PAGE_DOWN) => "对话记录向下翻一页",
        (L::Es, ids::APP_SCROLL_PAGE_DOWN) => "bajar una página en la conversación",

        (L::En, ids::APP_SCROLL_UP) => "hold the transcript one row higher",
        (L::Ko, ids::APP_SCROLL_UP) => "대화창 한 줄 위로 스크롤",
        (L::Jp, ids::APP_SCROLL_UP) => "会話ログを1行上へスクロール",
        (L::Zh, ids::APP_SCROLL_UP) => "对话记录向上滚一行",
        (L::Es, ids::APP_SCROLL_UP) => "subir una fila en la conversación",

        (L::En, ids::APP_SCROLL_DOWN) => "move the transcript one row back towards the end",
        (L::Ko, ids::APP_SCROLL_DOWN) => "대화창 한 줄 아래로 스크롤",
        (L::Jp, ids::APP_SCROLL_DOWN) => "会話ログを1行下へスクロール",
        (L::Zh, ids::APP_SCROLL_DOWN) => "对话记录向下滚一行",
        (L::Es, ids::APP_SCROLL_DOWN) => "bajar una fila en la conversación",

        (L::En, ids::APP_SCROLL_TOP) => "jump to the first message of the session",
        (L::Ko, ids::APP_SCROLL_TOP) => "세션 첫 메시지로 이동",
        (L::Jp, ids::APP_SCROLL_TOP) => "セッションの先頭メッセージへ移動",
        (L::Zh, ids::APP_SCROLL_TOP) => "跳转到会话第一条消息",
        (L::Es, ids::APP_SCROLL_TOP) => "ir al primer mensaje de la sesión",

        (L::En, ids::APP_SCROLL_BOTTOM) => "follow the end of the conversation again",
        (L::Ko, ids::APP_SCROLL_BOTTOM) => "대화 맨 아래로 이동해 자동 추적 재개",
        (L::Jp, ids::APP_SCROLL_BOTTOM) => "会話末尾へ移動して追従を再開",
        (L::Zh, ids::APP_SCROLL_BOTTOM) => "回到对话末尾并恢复自动跟随",
        (L::Es, ids::APP_SCROLL_BOTTOM) => "volver al final de la conversación",

        (L::En, ids::APP_EXPAND_TOOL) => "show the whole output of the selected cut tool call, or hide it again",
        (L::Ko, ids::APP_EXPAND_TOOL) => "선택된 도구 출력 전체 펼치기 또는 접기",
        (L::Jp, ids::APP_EXPAND_TOOL) => "選択したツール出力の展開・折りたたみを切替",
        (L::Zh, ids::APP_EXPAND_TOOL) => "展开或折叠所选工具调用的完整输出",
        (L::Es, ids::APP_EXPAND_TOOL) => "expandir o contraer la salida completa de la herramienta",

        (L::En, ids::APP_TOGGLE_TOOL_ACTIVITY) => "hide or show the record of finished tool calls",
        (L::Ko, ids::APP_TOGGLE_TOOL_ACTIVITY) => "완료된 도구 호출 기록 숨기기/표시",
        (L::Jp, ids::APP_TOGGLE_TOOL_ACTIVITY) => "完了したツール呼び出し履歴の表示・非表示を切替",
        (L::Zh, ids::APP_TOGGLE_TOOL_ACTIVITY) => "隐藏或显示已完成工具调用记录",
        (L::Es, ids::APP_TOGGLE_TOOL_ACTIVITY) => "ocultar o mostrar llamadas de herramientas terminadas",

        (L::En, ids::APP_CYCLE_EFFORT) => "step to the next reasoning effort, wrapping at the last one",
        (L::Ko, ids::APP_CYCLE_EFFORT) => "다음 추론 강도로 순환 전환",
        (L::Jp, ids::APP_CYCLE_EFFORT) => "次の推論強度へ循環切替",
        (L::Zh, ids::APP_CYCLE_EFFORT) => "循环切换下一档推理深度",
        (L::Es, ids::APP_CYCLE_EFFORT) => "pasar al siguiente nivel de razonamiento",

        (L::En, ids::APP_PICK_MODEL) => "pick the model this session uses",
        (L::Ko, ids::APP_PICK_MODEL) => "이 세션에서 사용할 모델 선택",
        (L::Jp, ids::APP_PICK_MODEL) => "このセッションで使うモデルを選択",
        (L::Zh, ids::APP_PICK_MODEL) => "选择当前会话使用的模型",
        (L::Es, ids::APP_PICK_MODEL) => "elegir el modelo de esta sesión",

        (L::En, ids::APP_COPY_DRAFT) => "copy the draft to the terminal clipboard",
        (L::Ko, ids::APP_COPY_DRAFT) => "입력 중인 초안을 클립보드에 복사",
        (L::Jp, ids::APP_COPY_DRAFT) => "入力中のドラフトをクリップボードへコピー",
        (L::Zh, ids::APP_COPY_DRAFT) => "将当前草稿复制到终端剪贴板",
        (L::Es, ids::APP_COPY_DRAFT) => "copiar el borrador al portapapeles",

        (L::En, ids::APP_COPY_LINE) => "copy the line under the cursor to the terminal clipboard",
        (L::Ko, ids::APP_COPY_LINE) => "커서가 있는 줄을 클립보드에 복사",
        (L::Jp, ids::APP_COPY_LINE) => "カーソル行をクリップボードへコピー",
        (L::Zh, ids::APP_COPY_LINE) => "将光标所在行复制到终端剪贴板",
        (L::Es, ids::APP_COPY_LINE) => "copiar la línea actual al portapapeles",

        (L::En, ids::APP_COPY_LAST) => "copy the last answer to the terminal clipboard",
        (L::Ko, ids::APP_COPY_LAST) => "가장 최근 답변을 클립보드에 복사",
        (L::Jp, ids::APP_COPY_LAST) => "最新の回答をクリップボードへコピー",
        (L::Zh, ids::APP_COPY_LAST) => "将最新回复复制到终端剪贴板",
        (L::Es, ids::APP_COPY_LAST) => "copiar la última respuesta al portapapeles",

        (L::En, ids::APP_COPY_CODE) => "copy the newest code block to the terminal clipboard",
        (L::Ko, ids::APP_COPY_CODE) => "가장 최근 코드 블록을 클립보드에 복사",
        (L::Jp, ids::APP_COPY_CODE) => "最新のコードブロックをクリップボードへコピー",
        (L::Zh, ids::APP_COPY_CODE) => "将最新代码块复制到终端剪贴板",
        (L::Es, ids::APP_COPY_CODE) => "copiar el último bloque de código al portapapeles",

        (L::En, ids::APP_CYCLE_MODEL) => "switch to the next model in models.shortlist, wrapping at the last one",
        (L::Ko, ids::APP_CYCLE_MODEL) => "models.shortlist의 다음 모델로 순환 전환",
        (L::Jp, ids::APP_CYCLE_MODEL) => "models.shortlist の次のモデルへ循環切替",
        (L::Zh, ids::APP_CYCLE_MODEL) => "切换到 models.shortlist 中的下一个模型",
        (L::Es, ids::APP_CYCLE_MODEL) => "cambiar al siguiente modelo en models.shortlist",

        (L::En, ids::APP_CYCLE_MODEL_BACK) => {
            "switch to the previous model in models.shortlist, wrapping at the first one"
        }
        (L::Ko, ids::APP_CYCLE_MODEL_BACK) => "models.shortlist의 이전 모델로 순환 전환",
        (L::Jp, ids::APP_CYCLE_MODEL_BACK) => "models.shortlist の前のモデルへ循環切替",
        (L::Zh, ids::APP_CYCLE_MODEL_BACK) => "切换到 models.shortlist 中的上一个模型",
        (L::Es, ids::APP_CYCLE_MODEL_BACK) => "cambiar al modelo anterior en models.shortlist",

        (L::En, ids::APP_REPAINT) => "paint the whole screen again, keeping the draft, the selection and the view",
        (L::Ko, ids::APP_REPAINT) => "초안과 선택 상태를 유지한 채 화면 전체 다시 그리기",
        (L::Jp, ids::APP_REPAINT) => "入力・選択・表示位置を保ったまま画面を再描画",
        (L::Zh, ids::APP_REPAINT) => "保持草稿与视图位置重绘整个屏幕",
        (L::Es, ids::APP_REPAINT) => "redibujar toda la pantalla conservando borrador y vista",

        (L::En, ids::APP_TOGGLE_THINKING) => "show or hide the model's reasoning for this session",
        (L::Ko, ids::APP_TOGGLE_THINKING) => "이 세션에서 모델 추론 표시 켜기/끄기",
        (L::Jp, ids::APP_TOGGLE_THINKING) => "このセッションのモデル推論表示を切替",
        (L::Zh, ids::APP_TOGGLE_THINKING) => "显示或隐藏当前会话的模型思考过程",
        (L::Es, ids::APP_TOGGLE_THINKING) => "mostrar u ocultar el razonamiento del modelo",

        (L::En, ids::APP_PLAN_MODE) => "put this session in read-only plan mode, like /plan on",
        (L::Ko, ids::APP_PLAN_MODE) => "읽기 전용 계획(plan) 모드 전환 (/plan on과 동일)",
        (L::Jp, ids::APP_PLAN_MODE) => "読み取り専用プランモードへ切替 (/plan on と同じ)",
        (L::Zh, ids::APP_PLAN_MODE) => "切换到只读计划模式（同 /plan on）",
        (L::Es, ids::APP_PLAN_MODE) => "activar modo plan de solo lectura (como /plan on)",

        (L::En, ids::APP_VOICE) => "start or finish on-device voice input",
        (L::Ko, ids::APP_VOICE) => "온디바이스 음성 입력 시작 또는 종료",
        (L::Jp, ids::APP_VOICE) => "オンデバイス音声入力を開始または終了",
        (L::Zh, ids::APP_VOICE) => "开始或结束本地语音输入",
        (L::Es, ids::APP_VOICE) => "iniciar o finalizar entrada de voz local",

        (L::En, ids::APP_LIVE_VOICE) => "toggle opt-in real-time live voice mode or capture",
        (L::Ko, ids::APP_LIVE_VOICE) => "실시간 음성 모드 또는 녹음 토글",
        (L::Jp, ids::APP_LIVE_VOICE) => "リアルタイム音声モードまたは録音を切替",
        (L::Zh, ids::APP_LIVE_VOICE) => "切换实时语音模式或采集",
        (L::Es, ids::APP_LIVE_VOICE) => "alternar modo o captura de voz en vivo",

        (L::En, ids::EDITOR_BACKSPACE) => "delete the character before the cursor",
        (L::Ko, ids::EDITOR_BACKSPACE) => "커서 앞 글자 삭제",
        (L::Jp, ids::EDITOR_BACKSPACE) => "カーソル前の1文字を削除",
        (L::Zh, ids::EDITOR_BACKSPACE) => "删除光标前一个字符",
        (L::Es, ids::EDITOR_BACKSPACE) => "borrar el carácter anterior al cursor",

        (L::En, ids::EDITOR_DELETE) => "delete the character at the cursor",
        (L::Ko, ids::EDITOR_DELETE) => "커서 위치 글자 삭제",
        (L::Jp, ids::EDITOR_DELETE) => "カーソル位置の1文字を削除",
        (L::Zh, ids::EDITOR_DELETE) => "删除光标处字符",
        (L::Es, ids::EDITOR_DELETE) => "borrar el carácter en el cursor",

        (L::En, ids::EDITOR_LEFT) => "move the cursor one character left",
        (L::Ko, ids::EDITOR_LEFT) => "커서 왼쪽으로 한 글자 이동",
        (L::Jp, ids::EDITOR_LEFT) => "カーソルを左に1文字移動",
        (L::Zh, ids::EDITOR_LEFT) => "光标左移一字符",
        (L::Es, ids::EDITOR_LEFT) => "mover el cursor un carácter a la izquierda",

        (L::En, ids::EDITOR_RIGHT) => "move the cursor one character right",
        (L::Ko, ids::EDITOR_RIGHT) => "커서 오른쪽으로 한 글자 이동",
        (L::Jp, ids::EDITOR_RIGHT) => "カーソルを右に1文字移動",
        (L::Zh, ids::EDITOR_RIGHT) => "光标右移一字符",
        (L::Es, ids::EDITOR_RIGHT) => "mover el cursor un carácter a la derecha",

        (L::En, ids::EDITOR_HOME) => "move the cursor to the start of its line",
        (L::Ko, ids::EDITOR_HOME) => "현재 줄 맨 앞으로 이동",
        (L::Jp, ids::EDITOR_HOME) => "行頭へ移動",
        (L::Zh, ids::EDITOR_HOME) => "光标移至行首",
        (L::Es, ids::EDITOR_HOME) => "mover el cursor al inicio de la línea",

        (L::En, ids::EDITOR_END) => "move the cursor to the end of its line",
        (L::Ko, ids::EDITOR_END) => "현재 줄 맨 끝으로 이동",
        (L::Jp, ids::EDITOR_END) => "行末へ移動",
        (L::Zh, ids::EDITOR_END) => "光标移至行尾",
        (L::Es, ids::EDITOR_END) => "mover el cursor al final de la línea",

        (L::En, ids::EDITOR_WORD_LEFT) => "move to the start of the word before the cursor",
        (L::Ko, ids::EDITOR_WORD_LEFT) => "이전 단어 시작으로 이동",
        (L::Jp, ids::EDITOR_WORD_LEFT) => "前の単語の先頭へ移動",
        (L::Zh, ids::EDITOR_WORD_LEFT) => "移动到前一个词开头",
        (L::Es, ids::EDITOR_WORD_LEFT) => "mover al inicio de la palabra anterior",

        (L::En, ids::EDITOR_WORD_RIGHT) => "move past the word after the cursor",
        (L::Ko, ids::EDITOR_WORD_RIGHT) => "다음 단어 끝으로 이동",
        (L::Jp, ids::EDITOR_WORD_RIGHT) => "次の単語の末尾へ移動",
        (L::Zh, ids::EDITOR_WORD_RIGHT) => "移动到下一个词末尾",
        (L::Es, ids::EDITOR_WORD_RIGHT) => "avanzar más allá de la siguiente palabra",

        (L::En, ids::EDITOR_HISTORY_PREV) => "step back through earlier drafts, then into the lines of the draft",
        (L::Ko, ids::EDITOR_HISTORY_PREV) => "이전 입력 기록 탐색 또는 초안 윗줄 이동",
        (L::Jp, ids::EDITOR_HISTORY_PREV) => "過去の入力履歴へ戻る、またはドラフトの上行へ移動",
        (L::Zh, ids::EDITOR_HISTORY_PREV) => "浏览更早的输入历史或移至草稿上一行",
        (L::Es, ids::EDITOR_HISTORY_PREV) => "ir a borradores anteriores o a la línea superior",

        (L::En, ids::EDITOR_HISTORY_NEXT) => "step forward again, back to the draft being typed",
        (L::Ko, ids::EDITOR_HISTORY_NEXT) => "다음 입력 기록 탐색 또는 작성 중인 초안으로 이동",
        (L::Jp, ids::EDITOR_HISTORY_NEXT) => "次の入力履歴へ進む、または入力中のドラフトへ戻る",
        (L::Zh, ids::EDITOR_HISTORY_NEXT) => "浏览较新的输入历史或返回当前草稿",
        (L::Es, ids::EDITOR_HISTORY_NEXT) => "avanzar en el historial hacia el borrador actual",

        (L::En, ids::EDITOR_NEWLINE) => "start a new line without sending the draft",
        (L::Ko, ids::EDITOR_NEWLINE) => "전송하지 않고 줄바꿈 입력",
        (L::Jp, ids::EDITOR_NEWLINE) => "送信せずに改行を挿入",
        (L::Zh, ids::EDITOR_NEWLINE) => "不发送草稿直接换行",
        (L::Es, ids::EDITOR_NEWLINE) => "insertar salto de línea sin enviar",

        (L::En, ids::EDITOR_KILL_TO_START) => "delete from the start of the line to the cursor",
        (L::Ko, ids::EDITOR_KILL_TO_START) => "줄 시작부터 커서까지 삭제",
        (L::Jp, ids::EDITOR_KILL_TO_START) => "行頭からカーソルまでを削除",
        (L::Zh, ids::EDITOR_KILL_TO_START) => "删除从行首到光标的内容",
        (L::Es, ids::EDITOR_KILL_TO_START) => "borrar desde el inicio de la línea hasta el cursor",

        (L::En, ids::EDITOR_KILL_TO_END) => "delete from the cursor to the end of the line",
        (L::Ko, ids::EDITOR_KILL_TO_END) => "커서부터 줄 끝까지 삭제",
        (L::Jp, ids::EDITOR_KILL_TO_END) => "カーソルから行末までを削除",
        (L::Zh, ids::EDITOR_KILL_TO_END) => "删除从光标到行尾的内容",
        (L::Es, ids::EDITOR_KILL_TO_END) => "borrar desde el cursor hasta el final de la línea",

        (L::En, ids::EDITOR_DELETE_WORD) => "delete the word before the cursor",
        (L::Ko, ids::EDITOR_DELETE_WORD) => "커서 앞 단어 삭제",
        (L::Jp, ids::EDITOR_DELETE_WORD) => "カーソル前の単語を削除",
        (L::Zh, ids::EDITOR_DELETE_WORD) => "删除光标前的单词",
        (L::Es, ids::EDITOR_DELETE_WORD) => "borrar la palabra anterior al cursor",

        (L::En, ids::EDITOR_COMPLETE) => {
            "fill the popup's selected command, complete the prefix, or fill a workspace path"
        }
        (L::Ko, ids::EDITOR_COMPLETE) => "팝업에서 선택한 명령 채우기, 접두사 완성 또는 경로 자동 완성",
        (L::Jp, ids::EDITOR_COMPLETE) => "選択中のコマンド・接頭辞・ワークスペースパスを補完",
        (L::Zh, ids::EDITOR_COMPLETE) => "填充选中命令、补全前缀或工作区路径",
        (L::Es, ids::EDITOR_COMPLETE) => "completar comando seleccionado, prefijo o ruta del workspace",

        (L::En, ids::EDITOR_PASTE_IMAGE) => "attach the image on the clipboard to the draft",
        (L::Ko, ids::EDITOR_PASTE_IMAGE) => "클립보드 이미지를 초안에 첨부",
        (L::Jp, ids::EDITOR_PASTE_IMAGE) => "クリップボードの画像をドラフトに添付",
        (L::Zh, ids::EDITOR_PASTE_IMAGE) => "将剪贴板中的图片附加到草稿",
        (L::Es, ids::EDITOR_PASTE_IMAGE) => "adjuntar la imagen del portapapeles al borrador",

        (L::En, ids::EDITOR_ACCEPT_SUGGESTION) => "fill the draft with the local suggestion shown after the caret",
        (L::Ko, ids::EDITOR_ACCEPT_SUGGESTION) => "커서 뒤에 표시된 로컬 제안 수락",
        (L::Jp, ids::EDITOR_ACCEPT_SUGGESTION) => "カーソル後のローカル補完候補を確定",
        (L::Zh, ids::EDITOR_ACCEPT_SUGGESTION) => "接受光标后的本地建议补全",
        (L::Es, ids::EDITOR_ACCEPT_SUGGESTION) => "aceptar la sugerencia local mostrada tras el cursor",

        (L::En, ids::EDITOR_HISTORY_SEARCH) => "search the drafts sent before this one",
        (L::Ko, ids::EDITOR_HISTORY_SEARCH) => "이전에 보낸 입력 기록 검색",
        (L::Jp, ids::EDITOR_HISTORY_SEARCH) => "過去の送信ドラフトを検索",
        (L::Zh, ids::EDITOR_HISTORY_SEARCH) => "搜索历史发送草稿",
        (L::Es, ids::EDITOR_HISTORY_SEARCH) => "buscar en borradores enviados anteriormente",

        (L::En, ids::EDITOR_EXTERNAL) => "edit the draft in $VISUAL or $EDITOR, then load the saved text",
        (L::Ko, ids::EDITOR_EXTERNAL) => "$VISUAL 또는 $EDITOR에서 초안을 편집해 불러오기",
        (L::Jp, ids::EDITOR_EXTERNAL) => "$VISUAL または $EDITOR でドラフトを編集して読み込む",
        (L::Zh, ids::EDITOR_EXTERNAL) => "在 $VISUAL 或 $EDITOR 中编辑草稿并加载保存内容",
        (L::Es, ids::EDITOR_EXTERNAL) => "editar el borrador en $VISUAL o $EDITOR y cargarlo",

        (L::En, ids::PROMPT_ALLOW) => "approve the parked tool call once",
        (L::Ko, ids::PROMPT_ALLOW) => "대기 중인 도구 호출 한 번 허용",
        (L::Jp, ids::PROMPT_ALLOW) => "待機中のツール呼び出しを1回許可",
        (L::Zh, ids::PROMPT_ALLOW) => "允许此待审批工具调用一次",
        (L::Es, ids::PROMPT_ALLOW) => "aprobar esta llamada de herramienta una vez",

        (L::En, ids::PROMPT_ALLOW_ALWAYS) => "approve this call and every later call like it",
        (L::Ko, ids::PROMPT_ALLOW_ALWAYS) => "이 호출과 이후 같은 호출을 항상 허용",
        (L::Jp, ids::PROMPT_ALLOW_ALWAYS) => "この呼び出しと以降の同種呼び出しを常に許可",
        (L::Zh, ids::PROMPT_ALLOW_ALWAYS) => "始终允许此次及后续同类工具调用",
        (L::Es, ids::PROMPT_ALLOW_ALWAYS) => "aprobar siempre esta llamada y similares",

        (L::En, ids::PROMPT_DENY) => "deny the parked tool call",
        (L::Ko, ids::PROMPT_DENY) => "대기 중인 도구 호출 거부",
        (L::Jp, ids::PROMPT_DENY) => "待機中のツール呼び出しを拒否",
        (L::Zh, ids::PROMPT_DENY) => "拒绝待审批工具调用",
        (L::Es, ids::PROMPT_DENY) => "denegar la llamada de herramienta",

        (L::En, ids::PROMPT_DISMISS) => "deny the parked call; a question stays open",
        (L::Ko, ids::PROMPT_DISMISS) => "대기 중인 호출 거부 (질문은 유지)",
        (L::Jp, ids::PROMPT_DISMISS) => "待機中の呼び出しを拒否 (質問はそのまま)",
        (L::Zh, ids::PROMPT_DISMISS) => "拒绝待审批调用（提问保持打开）",
        (L::Es, ids::PROMPT_DISMISS) => "denegar la llamada; una pregunta sigue abierta",

        (L::En, ids::PROMPT_CONFIRM) => "confirm a multi-choice question",
        (L::Ko, ids::PROMPT_CONFIRM) => "다중 선택 질문 확정",
        (L::Jp, ids::PROMPT_CONFIRM) => "複数選択の質問を確定",
        (L::Zh, ids::PROMPT_CONFIRM) => "确认多选问题",
        (L::Es, ids::PROMPT_CONFIRM) => "confirmar una pregunta de opción múltiple",

        _ => return None,
    };
    Some(value)
}

/// After `/keys`: how to find the name `keybindings.toml` uses.
pub fn keys_find(lang: Language, path: &str) -> String {
    match lang {
        Language::Ko => format!("/keys <찾을 말>로 단축키를 찾고, {path}에 쓸 동작 이름을 볼 수 있습니다"),
        Language::Jp => format!("/keys <検索語> でキーを探し、{path} に書く動作名を表示します"),
        Language::Zh => format!("/keys <文字> 可查找快捷键，并显示写入 {path} 的动作名"),
        Language::Es => format!("/keys <texto> busca un atajo y muestra el nombre de la acción para {path}"),
        _ => format!("/keys <text> finds a key and shows the action name to use in {path}"),
    }
}

/// `/keys <text>` that finds nothing.
pub fn keys_none(lang: Language, text: &str) -> String {
    match lang {
        Language::Ko => format!("`{text}`에 맞는 단축키가 없습니다. /keys로 모두 볼 수 있습니다"),
        Language::Jp => format!("`{text}` に一致するキーはありません。/keys ですべて表示します"),
        Language::Zh => format!("没有与 `{text}` 匹配的快捷键；/keys 可列出全部"),
        Language::Es => format!("ningún atajo coincide con `{text}`; /keys los muestra todos"),
        _ => format!("no key matches `{text}`; /keys lists them all"),
    }
}

/// In place of the answers while a window has the keys.
pub fn close_to_answer(lang: Language) -> &'static str {
    match lang {
        Language::Ko => "위의 창을 닫으면 답할 수 있습니다",
        Language::Jp => "上のウィンドウを閉じると回答できます",
        Language::Zh => "关闭上面的窗口后即可作答",
        Language::Es => "cierra la ventana de arriba para responder",
        _ => "close the window above to answer",
    }
}

/// Appended to the line about an unknown command.
pub fn did_you_mean(lang: Language, name: &str) -> String {
    match lang {
        Language::Ko => format!(". 혹시 `/{name}`인가요?"),
        Language::Jp => format!("。`/{name}` のことですか？"),
        Language::Zh => format!("。您是指 `/{name}` 吗？"),
        Language::Es => format!(". ¿Quiso decir `/{name}`?"),
        _ => format!(". Did you mean `/{name}`?"),
    }
}
