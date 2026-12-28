//! Five-language descriptions of the key actions `/keys` lists.

use crate::keys::ids;
use horon_agent_tool_types::Language;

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
