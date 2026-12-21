//! Five-language (`/settings`) tabs, groups, setting labels, and descriptions.

use horon_agent_tool_types::Language;

pub fn lookup_tab(lang: Language, tab: &str) -> Option<&'static str> {
    use Language as L;
    let value = match (lang, tab) {
        (L::En, "Appearance") => "Appearance",
        (L::Ko, "Appearance") => "화면",
        (L::Jp, "Appearance") => "外観",
        (L::Zh, "Appearance") => "外观",
        (L::Es, "Appearance") => "Apariencia",

        (L::En, "Status line") => "Status line",
        (L::Ko, "Status line") => "상태줄",
        (L::Jp, "Status line") => "ステータス行",
        (L::Zh, "Status line") => "状态栏",
        (L::Es, "Status line") => "Barra de estado",

        (L::En, "Editor") => "Editor",
        (L::Ko, "Editor") => "편집기",
        (L::Jp, "Editor") => "エディタ",
        (L::Zh, "Editor") => "编辑器",
        (L::Es, "Editor") => "Editor",

        (L::En, "Transcript") => "Transcript",
        (L::Ko, "Transcript") => "대화창",
        (L::Jp, "Transcript") => "会話ログ",
        (L::Zh, "Transcript") => "对话记录",
        (L::Es, "Transcript") => "Conversación",

        (L::En, "Memory") => "Memory",
        (L::Ko, "Memory") => "메모리",
        (L::Jp, "Memory") => "メモリ",
        (L::Zh, "Memory") => "记忆",
        (L::Es, "Memory") => "Memoria",

        (L::En, "Daemon") => "Daemon",
        (L::Ko, "Daemon") => "데몬",
        (L::Jp, "Daemon") => "デーモン",
        (L::Zh, "Daemon") => "守护进程",
        (L::Es, "Daemon") => "Daemon",

        _ => return None,
    };
    Some(value)
}

pub fn lookup_group(lang: Language, group: &str) -> Option<&'static str> {
    use Language as L;
    let value = match (lang, group) {
        (L::Ko, "Shared") => "공통",
        (L::Ko, "Local") => "로컬",
        (L::En, "Language") => "Language",
        (L::Ko, "Language") => "언어",
        (L::Jp, "Language") => "言語",
        (L::Zh, "Language") => "语言",
        (L::Es, "Language") => "Idioma",

        (L::En, "Timezone") => "Timezone",
        (L::Ko, "Timezone") => "시간대",
        (L::Jp, "Timezone") => "タイムゾーン",
        (L::Zh, "Timezone") => "时区",
        (L::Es, "Timezone") => "Zona horaria",

        (L::En, "Theme") => "Theme",
        (L::Ko, "Theme") => "테마",
        (L::Jp, "Theme") => "テーマ",
        (L::Zh, "Theme") => "主题",
        (L::Es, "Theme") => "Tema",

        (L::En, "Glyphs") => "Glyphs",
        (L::Ko, "Glyphs") => "기호",
        (L::Jp, "Glyphs") => "記号",
        (L::Zh, "Glyphs") => "符号",
        (L::Es, "Glyphs") => "Símbolos",

        (L::En, "Motion") => "Motion",
        (L::Ko, "Motion") => "모션",
        (L::Jp, "Motion") => "モーション",
        (L::Zh, "Motion") => "动效",
        (L::Es, "Motion") => "Movimiento",

        (L::En, "Colour") => "Colour",
        (L::Ko, "Colour") => "색상",
        (L::Jp, "Colour") => "配色",
        (L::Zh, "Colour") => "颜色",
        (L::Es, "Colour") => "Color",

        (L::En, "Window") => "Window",
        (L::Ko, "Window") => "창",
        (L::Jp, "Window") => "ウィンドウ",
        (L::Zh, "Window") => "窗口",
        (L::Es, "Window") => "Ventana",

        (L::En, "Layout") => "Layout",
        (L::Ko, "Layout") => "배치",
        (L::Jp, "Layout") => "レイアウト",
        (L::Zh, "Layout") => "布局",
        (L::Es, "Layout") => "Diseño",

        (L::En, "Segments") => "Segments",
        (L::Ko, "Segments") => "항목",
        (L::Jp, "Segments") => "セグメント",
        (L::Zh, "Segments") => "分段",
        (L::Es, "Segments") => "Segmentos",

        (L::En, "Style") => "Style",
        (L::Ko, "Style") => "스타일",
        (L::Jp, "Style") => "スタイル",
        (L::Zh, "Style") => "样式",
        (L::Es, "Style") => "Estilo",

        (L::En, "Terminal") => "Terminal",
        (L::Ko, "Terminal") => "터미널",
        (L::Jp, "Terminal") => "ターミナル",
        (L::Zh, "Terminal") => "终端",
        (L::Es, "Terminal") => "Terminal",

        (L::En, "Keys") => "Keys",
        (L::Ko, "Keys") => "키 입력",
        (L::Jp, "Keys") => "キー操作",
        (L::Zh, "Keys") => "按键",
        (L::Es, "Keys") => "Teclas",

        (L::En, "Suggestions") => "Suggestions",
        (L::Ko, "Suggestions") => "입력 제안",
        (L::Jp, "Suggestions") => "入力候補",
        (L::Zh, "Suggestions") => "输入建议",
        (L::Es, "Suggestions") => "Sugerencias",

        (L::En, "Content") => "Content",
        (L::Ko, "Content") => "표시 내용",
        (L::Jp, "Content") => "表示内容",
        (L::Zh, "Content") => "内容显示",
        (L::Es, "Content") => "Contenido",

        (L::En, "Models") => "Models",
        (L::Ko, "Models") => "모델",
        (L::Jp, "Models") => "モデル",
        (L::Zh, "Models") => "模型",
        (L::Es, "Models") => "Modelos",

        (L::En, "Live voice") => "Live voice",
        (L::Ko, "Live voice") => "실시간 음성",
        (L::Jp, "Live voice") => "ライブ音声",
        (L::Zh, "Live voice") => "实时语音",
        (L::Es, "Live voice") => "Voz en vivo",

        (L::En, "Backend") => "Backend",
        (L::Ko, "Backend") => "저장소",
        (L::Jp, "Backend") => "バックエンド",
        (L::Zh, "Backend") => "后端",
        (L::Es, "Backend") => "Backend",

        _ => return None,
    };
    Some(value)
}

pub fn lookup_label(lang: Language, id: &str) -> Option<&'static str> {
    use Language as L;
    let value = match (lang, id) {
        (L::Ko, "sharpshooter.interval_minutes") => "통합 간격(분)",
        (L::Ko, "sharpshooter.min_prompt_length") => "최소 프롬프트 길이",
        (L::Ko, "sharpshooter.injection_token_limit") => "주입 토큰 한도",
        (L::Ko, "mnemopi.auto_recall") => "자동 회상",
        (L::Ko, "mnemopi.auto_retain") => "자동 보존",
        (L::Ko, "mnemopi.retain_every_n_turns") => "보존 주기(턴)",
        (L::Ko, "mnemopi.recall_limit") => "회상 결과 수",
        (L::Ko, "mnemopi.recall_context_turns") => "회상에 사용할 최근 턴",
        (L::Ko, "mnemopi.recall_max_query_chars") => "회상 검색어 글자 수",
        (L::Ko, "mnemopi.injection_token_limit") => "주입 토큰 한도",
        (L::Ko, "mnemopi.no_embeddings") => "임베딩 사용 안 함",
        (L::Ko, "memories.max_rollout_age_days") => "최대 세션 나이(일)",
        (L::Ko, "memories.min_rollout_idle_hours") => "최소 대기 시간(시간)",
        (L::Ko, "memories.max_rollouts_per_startup") => "시작 시 세션 수 한도",
        (L::Ko, "memories.max_raw_memories_for_global") => "전역 요약 입력 수",
        (L::Ko, "memories.summary_injection_token_limit") => "요약 주입 토큰 한도",
        (L::Ko, "hindsight.auto_recall") => "원격 자동 회상",
        (L::Ko, "hindsight.auto_retain") => "원격 자동 보존",
        (L::Ko, "hindsight.retain_every_n_turns") => "원격 보존 주기(턴)",
        (L::Ko, "hindsight.recall_max_tokens") => "회상 토큰 한도",
        (L::Ko, "hindsight.mental_models_enabled") => "멘탈 모델",
        (L::Ko, "hindsight.mental_model_max_tokens") => "멘탈 모델 토큰 한도",
        (L::Ko, "agents.memory_consolidation_min_new") => "통합에 필요한 새 항목 수",
        (L::Ko, "agents.memory_consolidation_summary_bytes") => "Wiki 요약 바이트 한도",
        (L::Ko, "autolearn.enabled") => "자동 학습",
        (L::En, "language") => "TUI language",
        (L::Ko, "language") => "TUI 언어",
        (L::Jp, "language") => "TUI の言語",
        (L::Zh, "language") => "TUI 语言",
        (L::Es, "language") => "Idioma de la TUI",

        (L::En, "timezone") => "Timezone",
        (L::Ko, "timezone") => "시간대",
        (L::Jp, "timezone") => "タイムゾーン",
        (L::Zh, "timezone") => "时区",
        (L::Es, "timezone") => "Zona horaria",

        (L::En, "theme") => "Theme",
        (L::Ko, "theme") => "테마",
        (L::Jp, "theme") => "テーマ",
        (L::Zh, "theme") => "主题",
        (L::Es, "theme") => "Tema",

        (L::En, "symbols") => "Symbol set",
        (L::Ko, "symbols") => "기호 세트",
        (L::Jp, "symbols") => "記号セット",
        (L::Zh, "symbols") => "符号集",
        (L::Es, "symbols") => "Símbolos",

        (L::En, "motion.preset") => "Motion",
        (L::Ko, "motion.preset") => "모션",
        (L::Jp, "motion.preset") => "モーション",
        (L::Zh, "motion.preset") => "动效预设",
        (L::Es, "motion.preset") => "Movimiento",

        (L::En, "motion.spinner_interval") => "Spinner interval",
        (L::Ko, "motion.spinner_interval") => "스피너 간격",
        (L::Jp, "motion.spinner_interval") => "スピナー間隔",
        (L::Zh, "motion.spinner_interval") => "旋转动画间隔",
        (L::Es, "motion.spinner_interval") => "Intervalo spinner",

        (L::En, "motion.max_fps") => "Max FPS",
        (L::Ko, "motion.max_fps") => "최대 FPS",
        (L::Jp, "motion.max_fps") => "最大 FPS",
        (L::Zh, "motion.max_fps") => "最大 FPS",
        (L::Es, "motion.max_fps") => "FPS máximos",

        (L::En, "appearance.changes") => "Change colours",
        (L::Ko, "appearance.changes") => "변경 색상",
        (L::Jp, "appearance.changes") => "差分カラー",
        (L::Zh, "appearance.changes") => "差异配色",
        (L::Es, "appearance.changes") => "Colores de cambios",

        (L::En, "appearance.colors") => "Terminal colours",
        (L::Ko, "appearance.colors") => "터미널 색 깊이",
        (L::Jp, "appearance.colors") => "端末の色数",
        (L::Zh, "appearance.colors") => "终端颜色深度",
        (L::Es, "appearance.colors") => "Colores del terminal",

        (L::En, "title.enabled") => "Manage window title",
        (L::Ko, "title.enabled") => "창 제목 관리",
        (L::Jp, "title.enabled") => "ウィンドウ題名",
        (L::Zh, "title.enabled") => "管理窗口标题",
        (L::Es, "title.enabled") => "Título de ventana",

        (L::En, "title.state") => "Title state",
        (L::Ko, "title.state") => "제목에 상태 표시",
        (L::Jp, "title.state") => "題名に状態表示",
        (L::Zh, "title.state") => "标题状态标记",
        (L::Es, "title.state") => "Estado en título",

        (L::En, "statusline.preset") => "Preset",
        (L::Ko, "statusline.preset") => "프리셋",
        (L::Jp, "statusline.preset") => "プリセット",
        (L::Zh, "statusline.preset") => "预设",
        (L::Es, "statusline.preset") => "Preajuste",

        (L::En, "statusline.left") => "Left segments",
        (L::Ko, "statusline.left") => "왼쪽 항목",
        (L::Jp, "statusline.left") => "左セグメント",
        (L::Zh, "statusline.left") => "左侧分段",
        (L::Es, "statusline.left") => "Segmentos izq.",

        (L::En, "statusline.right") => "Right segments",
        (L::Ko, "statusline.right") => "오른쪽 항목",
        (L::Jp, "statusline.right") => "右セグメント",
        (L::Zh, "statusline.right") => "右侧分段",
        (L::Es, "statusline.right") => "Segmentos der.",

        (L::En, "statusline.path_max") => "Path length",
        (L::Ko, "statusline.path_max") => "경로 길이",
        (L::Jp, "statusline.path_max") => "パス長",
        (L::Zh, "statusline.path_max") => "路径长度",
        (L::Es, "statusline.path_max") => "Longitud de ruta",

        (L::En, "statusline.context_window") => "Context window",
        (L::Ko, "statusline.context_window") => "컨텍스트 창",
        (L::Jp, "statusline.context_window") => "コンテキスト枠",
        (L::Zh, "statusline.context_window") => "上下文窗口",
        (L::Es, "statusline.context_window") => "Ventana contexto",

        (L::En, "statusline.separator") => "Separator",
        (L::Ko, "statusline.separator") => "구분 기호",
        (L::Jp, "statusline.separator") => "区切り記号",
        (L::Zh, "statusline.separator") => "分隔符",
        (L::Es, "statusline.separator") => "Separador",

        (L::En, "statusline.background") => "Background",
        (L::Ko, "statusline.background") => "배경색",
        (L::Jp, "statusline.background") => "背景",
        (L::Zh, "statusline.background") => "背景",
        (L::Es, "statusline.background") => "Fondo",

        (L::En, "terminal.progress") => "Tab progress",
        (L::Ko, "terminal.progress") => "탭 진행률",
        (L::Jp, "terminal.progress") => "タブ進捗表示",
        (L::Zh, "terminal.progress") => "标签页进度",
        (L::Es, "terminal.progress") => "Progreso pestaña",

        (L::En, "terminal.program_status") => "Program status",
        (L::Ko, "terminal.program_status") => "프로그램 상태",
        (L::Jp, "terminal.program_status") => "プログラム状態",
        (L::Zh, "terminal.program_status") => "程序状态",
        (L::Es, "terminal.program_status") => "Estado programa",

        (L::En, "editor.submit_on_enter") => "Enter sends",
        (L::Ko, "editor.submit_on_enter") => "Enter로 전송",
        (L::Jp, "editor.submit_on_enter") => "Enter で送信",
        (L::Zh, "editor.submit_on_enter") => "Enter 发送",
        (L::Es, "editor.submit_on_enter") => "Enter envía",

        (L::En, "editor.vim") => "Vim keys",
        (L::Ko, "editor.vim") => "Vim 키",
        (L::Jp, "editor.vim") => "Vim キー",
        (L::Zh, "editor.vim") => "Vim 按键",
        (L::Es, "editor.vim") => "Teclas de Vim",

        (L::En, "editor.suggestions") => "Local suggestions",
        (L::Ko, "editor.suggestions") => "로컬 제안",
        (L::Jp, "editor.suggestions") => "ローカル候補",
        (L::Zh, "editor.suggestions") => "本地建议",
        (L::Es, "editor.suggestions") => "Sugerencias locales",

        (L::En, "transcript.tool_output_lines") => "Tool output lines",
        (L::Ko, "transcript.tool_output_lines") => "도구 출력 줄 수",
        (L::Jp, "transcript.tool_output_lines") => "ツール出力行数",
        (L::Zh, "transcript.tool_output_lines") => "工具输出行数",
        (L::Es, "transcript.tool_output_lines") => "Líneas salida",

        (L::En, "transcript.show_tool_activity") => "Show tool activity",
        (L::Ko, "transcript.show_tool_activity") => "도구 활동 표시",
        (L::Jp, "transcript.show_tool_activity") => "ツール履歴表示",
        (L::Zh, "transcript.show_tool_activity") => "显示工具活动",
        (L::Es, "transcript.show_tool_activity") => "Actividad tools",

        (L::En, "transcript.mouse_scroll") => "Wheel scrolls",
        (L::Ko, "transcript.mouse_scroll") => "휠 스크롤",
        (L::Jp, "transcript.mouse_scroll") => "ホイール移動",
        (L::Zh, "transcript.mouse_scroll") => "滚轮滚动",
        (L::Es, "transcript.mouse_scroll") => "Rueda desplaza",

        (L::En, "transcript.show_reasoning") => "Show thinking",
        (L::Ko, "transcript.show_reasoning") => "추론 과정 표시",
        (L::Jp, "transcript.show_reasoning") => "思考過程を表示",
        (L::Zh, "transcript.show_reasoning") => "显示思考过程",
        (L::Es, "transcript.show_reasoning") => "Mostrar pensado",

        (L::En, "transcript.markdown") => "Markdown",
        (L::Ko, "transcript.markdown") => "Markdown",
        (L::Jp, "transcript.markdown") => "Markdown",
        (L::Zh, "transcript.markdown") => "Markdown",
        (L::Es, "transcript.markdown") => "Markdown",

        (L::En, "transcript.turn_usage") => "Turn usage",
        (L::Ko, "transcript.turn_usage") => "턴 사용량",
        (L::Jp, "transcript.turn_usage") => "ターン使用量",
        (L::Zh, "transcript.turn_usage") => "回合用量",
        (L::Es, "transcript.turn_usage") => "Uso del turno",

        (L::En, "transcript.work_notes") => "Work notes",
        (L::Ko, "transcript.work_notes") => "작업 메모",
        (L::Jp, "transcript.work_notes") => "作業メモ",
        (L::Zh, "transcript.work_notes") => "工作备注",
        (L::Es, "transcript.work_notes") => "Notas de trabajo",

        (L::En, "transcript.visual_blocks") => "Visual blocks",
        (L::Ko, "transcript.visual_blocks") => "시각 블록",
        (L::Jp, "transcript.visual_blocks") => "図ブロック",
        (L::Zh, "transcript.visual_blocks") => "可视化块",
        (L::Es, "transcript.visual_blocks") => "Bloques visuales",

        (L::En, "transcript.charts") => "Charts",
        (L::Ko, "transcript.charts") => "차트",
        (L::Jp, "transcript.charts") => "チャート",
        (L::Zh, "transcript.charts") => "图表",
        (L::Es, "transcript.charts") => "Gráficos",

        (L::En, "models.shortlist") => "Cycle list",
        (L::Ko, "models.shortlist") => "순환 목록",
        (L::Jp, "models.shortlist") => "切替リスト",
        (L::Zh, "models.shortlist") => "轮换列表",
        (L::Es, "models.shortlist") => "Lista de ciclo",

        (L::En, "voice.live_enabled") => "Live voice enabled",
        (L::Ko, "voice.live_enabled") => "실시간 음성 사용",
        (L::Jp, "voice.live_enabled") => "ライブ音声有効",
        (L::Zh, "voice.live_enabled") => "启用实时语音",
        (L::Es, "voice.live_enabled") => "Voz en vivo",

        (L::En, "voice.live_adapter") => "Live adapter",
        (L::Ko, "voice.live_adapter") => "음성 어댑터",
        (L::Jp, "voice.live_adapter") => "音声アダプタ",
        (L::Zh, "voice.live_adapter") => "实时适配器",
        (L::Es, "voice.live_adapter") => "Adaptador voz",

        (L::En, "voice.live_endpoint") => "Live endpoint",
        (L::Ko, "voice.live_endpoint") => "음성 엔드포인트",
        (L::Jp, "voice.live_endpoint") => "音声URL",
        (L::Zh, "voice.live_endpoint") => "实时端点",
        (L::Es, "voice.live_endpoint") => "Endpoint voz",

        (L::En, "voice.live_api_key_env") => "Live key env",
        (L::Ko, "voice.live_api_key_env") => "음성 키 변수",
        (L::Jp, "voice.live_api_key_env") => "音声キー変数",
        (L::Zh, "voice.live_api_key_env") => "密钥环境变量",
        (L::Es, "voice.live_api_key_env") => "Variable clave",

        (L::En, "voice.live_model") => "Live model",
        (L::Ko, "voice.live_model") => "음성 모델",
        (L::Jp, "voice.live_model") => "音声モデル",
        (L::Zh, "voice.live_model") => "实时模型",
        (L::Es, "voice.live_model") => "Modelo voz",

        (L::En, "voice.live_command") => "Live command",
        (L::Ko, "voice.live_command") => "음성 명령어",
        (L::Jp, "voice.live_command") => "音声コマンド",
        (L::Zh, "voice.live_command") => "实时命令",
        (L::Es, "voice.live_command") => "Comando voz",

        (L::En, "voice.live_fallback_to_text") => "Text fallback",
        (L::Ko, "voice.live_fallback_to_text") => "텍스트 자동 전환",
        (L::Jp, "voice.live_fallback_to_text") => "テキスト切替",
        (L::Zh, "voice.live_fallback_to_text") => "回退到文本",
        (L::Es, "voice.live_fallback_to_text") => "Vuelta a texto",

        (L::En, "memory.backend") => "Memory backend",
        (L::Ko, "memory.backend") => "메모리 백엔드",
        (L::Jp, "memory.backend") => "メモリバックエンド",
        (L::Zh, "memory.backend") => "记忆后端",
        (L::Es, "memory.backend") => "Backend memoria",

        _ => return None,
    };
    Some(value)
}

pub fn lookup_description(lang: Language, id: &str) -> Option<&'static str> {
    use Language as L;
    let value = match (lang, id) {
        (L::Ko, "sharpshooter.interval_minutes") => "메모리 통합 작업 사이의 최소 시간.",
        (L::Ko, "sharpshooter.min_prompt_length") => "메모리 추출에 필요한 최소 사용자 입력 글자 수.",
        (L::Ko, "sharpshooter.injection_token_limit") => "결정 기록을 프롬프트에 넣을 때의 대략적인 토큰 한도.",
        (L::Ko, "mnemopi.auto_recall") => "세션 시작 시 선택한 메모리 저장소에서 회상한다.",
        (L::Ko, "mnemopi.auto_retain") => "조건을 만족하는 대화를 선택한 저장소에 보존한다.",
        (L::Ko, "mnemopi.retain_every_n_turns") => "몇 턴마다 자동으로 보존할지 정한다.",
        (L::Ko, "mnemopi.recall_limit") => "한 번에 가져올 메모리 항목의 최대 개수.",
        (L::Ko, "mnemopi.recall_context_turns") => "회상 검색어를 만들 때 고려할 최근 턴 수.",
        (L::Ko, "mnemopi.recall_max_query_chars") => "회상 검색어의 최대 길이.",
        (L::Ko, "mnemopi.injection_token_limit") => "회상한 메모리를 프롬프트에 넣을 때의 대략적인 토큰 한도.",
        (L::Ko, "mnemopi.no_embeddings") => "임베딩 호출을 건너뛰고 다른 회상 신호를 사용한다.",
        (L::Ko, "memories.max_rollout_age_days") => "로컬 요약에 포함할 세션의 최대 나이.",
        (L::Ko, "memories.min_rollout_idle_hours") => "세션을 요약하기 전에 기다릴 최소 시간.",
        (L::Ko, "memories.max_rollouts_per_startup") => "시작할 때 검토할 세션의 최대 개수.",
        (L::Ko, "memories.max_raw_memories_for_global") => "공유 로컬 요약에 사용할 원본 메모리의 최대 개수.",
        (L::Ko, "memories.summary_injection_token_limit") => "로컬 요약을 프롬프트에 넣을 때의 대략적인 토큰 한도.",
        (L::Ko, "hindsight.auto_recall") => "이미 설정된 Hindsight 서비스에서 메모리를 가져온다.",
        (L::Ko, "hindsight.auto_retain") => {
            "조건을 만족하는 세션 데이터가 기존 Hindsight 서비스에 보존되도록 허용한다."
        }
        (L::Ko, "hindsight.retain_every_n_turns") => "몇 턴마다 원격으로 자동 보존할지 정한다.",
        (L::Ko, "hindsight.recall_max_tokens") => "한 번의 회상 요청에 사용할 최대 토큰 수.",
        (L::Ko, "hindsight.mental_models_enabled") => "기존 Hindsight 서비스에서 멘탈 모델을 회상한다.",
        (L::Ko, "hindsight.mental_model_max_tokens") => "멘탈 모델 조회에 사용할 최대 토큰 수.",
        (L::Ko, "agents.memory_consolidation_min_new") => "Wiki 메모리를 통합하는 데 필요한 최소 새 항목 수.",
        (L::Ko, "agents.memory_consolidation_summary_bytes") => "Wiki 통합 요약의 최대 크기.",
        (L::Ko, "autolearn.enabled") => "백엔드와 세션 정책이 허용할 때 learn 도구를 표시한다.",
        (L::En, "language") => {
            "Interface only. Auto follows this device (fallback en). Use /language reply for generated answers."
        }
        (L::Ko, "language") => {
            "화면에만 적용합니다. auto는 기기 언어를 따릅니다(대체 en). 답변 언어는 /language reply로 바꿉니다."
        }
        (L::Jp, "language") => {
            "画面にのみ適用します。auto は端末の言語を使います（既定 en）。応答は /language reply で変更します。"
        }
        (L::Zh, "language") => "仅控制界面。auto 使用本机语言（后备 en）。使用 /language reply 更改回复语言。",
        (L::Es, "language") => {
            "Solo cambia la interfaz. auto sigue el idioma de este dispositivo (en por defecto). Usa /language reply para las respuestas."
        }

        (L::En, "timezone") => {
            "IANA timezone for prompts, schedules, logs, and timestamps: auto detects device timezone (fallback UTC); explicit zone always wins."
        }
        (L::Ko, "timezone") => {
            "프롬프트·예약·로그·시각 표시에 쓰는 IANA 시간대: auto는 기기 시간대를 자동 감지(실패 시 UTC), 직접 지정 시 항상 우선합니다."
        }
        (L::Jp, "timezone") => {
            "プロンプト・予約・ログ・時刻表示の IANA タイムゾーン: auto は端末の設定を自動検出(失敗時は UTC)、明示指定は常に優先されます。"
        }
        (L::Zh, "timezone") => {
            "用于提示词、定时任务、日志与时间显示的 IANA 时区：auto 自动检测设备时区（回退 UTC），显式指定始终优先。"
        }
        (L::Es, "timezone") => {
            "Zona horaria IANA para prompts, tareas programadas, logs y marcas de tiempo: auto detecta la del dispositivo (UTC de respaldo); un valor explícito siempre prevalece."
        }

        (L::En, "theme") => {
            "Colour theme: a built-in theme or a file in $HORON_HOME/themes; /settings previews each choice live."
        }
        (L::Ko, "theme") => {
            "색상 테마: 내장 테마 또는 $HORON_HOME/themes 아래 파일; /settings에서 각 선택을 미리 봅니다."
        }
        (L::Jp, "theme") => {
            "カラーテーマ: 組み込みテーマまたは $HORON_HOME/themes 内のファイル。/settings で各候補をライブプレビューします。"
        }
        (L::Zh, "theme") => "配色主题：内置主题或 $HORON_HOME/themes 中的主题文件；/settings 会实时预览每个选项。",
        (L::Es, "theme") => {
            "Tema de color: un tema integrado o un archivo en $HORON_HOME/themes; /settings muestra cada opción en vivo."
        }

        (L::En, "symbols") => "Unicode, Nerd Font or plain ASCII glyphs.",
        (L::Ko, "symbols") => "Unicode, Nerd Font 또는 일반 ASCII 기호 세트.",
        (L::Jp, "symbols") => "Unicode、Nerd Font、または ASCII 記号セット。",
        (L::Zh, "symbols") => "Unicode、Nerd Font 或纯 ASCII 符号集。",
        (L::Es, "symbols") => "Símbolos Unicode, Nerd Font o ASCII plano.",

        (L::En, "motion.preset") => {
            "Full animates the spinner, reduced freezes it, static draws no spinner and adds no frames."
        }
        (L::Ko, "motion.preset") => {
            "full은 스피너 애니메이션, reduced는 고정, static은 스피너 없이 프레임을 절약합니다."
        }
        (L::Jp, "motion.preset") => "full はスピナー表示、reduced は静止、static はスピナーを描画しません。",
        (L::Zh, "motion.preset") => "full 启用旋转动画，reduced 冻结动画，static 不绘制旋转图标。",
        (L::Es, "motion.preset") => "full anima el spinner, reduced lo fija y static no lo dibuja.",

        (L::En, "motion.spinner_interval") => "Milliseconds one spinner frame stays, 40 to 2000.",
        (L::Ko, "motion.spinner_interval") => "스피너 한 프레임 유지 시간(밀리초, 40∼2000).",
        (L::Jp, "motion.spinner_interval") => "スピナー1フレームの表示時間(ミリ秒、40〜2000)。",
        (L::Zh, "motion.spinner_interval") => "旋转动画每帧停留毫秒数（40 至 2000）。",
        (L::Es, "motion.spinner_interval") => "Milisegundos por cuadro del spinner, de 40 a 2000.",

        (L::En, "motion.max_fps") => "Most frames a second a streaming turn draws, 1 to 240.",
        (L::Ko, "motion.max_fps") => "스트리밍 응답 중 초당 최대 그리기 프레임 수(1∼240).",
        (L::Jp, "motion.max_fps") => "ストリーミング中の1秒あたり最大描画フレーム数(1〜240)。",
        (L::Zh, "motion.max_fps") => "流式输出时每秒最大渲染帧数（1 至 240）。",
        (L::Es, "motion.max_fps") => "Máximo de cuadros por segundo durante la transmisión, de 1 a 240.",

        (L::En, "appearance.changes") => {
            "Additions and removals in the theme's own pair, or an accessible pair that stays apart for colour-vision differences."
        }
        (L::Ko, "appearance.changes") => "추가/삭제 강조를 테마 기본 색상이나 색각 접근성 대비 색상으로 표시합니다.",
        (L::Jp, "appearance.changes") => "追加・削除の色をテーマ既定または色覚アクセシビリティ対応配色にします。",
        (L::Zh, "appearance.changes") => "增删高亮使用主题默认配色或无障碍高区分配色。",
        (L::Es, "appearance.changes") => "Colores de adiciones/eliminaciones del tema o paleta accesible.",

        (L::En, "appearance.colors") => {
            "How many colours the terminal shows: auto reads NO_COLOR, COLORTERM and TERM; truecolor, 256 and 16 force a depth; none draws text attributes only."
        }
        (L::Ko, "appearance.colors") => {
            "터미널이 보여 주는 색 수입니다. auto는 NO_COLOR, COLORTERM, TERM을 읽고, truecolor·256·16은 그 깊이로 고정하며, none은 색 없이 굵게·밑줄만 씁니다."
        }
        (L::Jp, "appearance.colors") => {
            "端末が表示できる色数。auto は NO_COLOR・COLORTERM・TERM を読み、truecolor・256・16 は固定、none は色を使わず文字装飾だけで描きます。"
        }
        (L::Zh, "appearance.colors") => {
            "终端可显示的颜色数。auto 读取 NO_COLOR、COLORTERM 和 TERM；truecolor、256、16 强制指定；none 只用文字样式不用颜色。"
        }
        (L::Es, "appearance.colors") => {
            "Colores que muestra el terminal: auto lee NO_COLOR, COLORTERM y TERM; truecolor, 256 y 16 fijan la profundidad; none solo usa atributos de texto."
        }

        (L::En, "title.enabled") => "Let Horon name the terminal window. Changes apply on the next launch.",
        (L::Ko, "title.enabled") => "Horon이 터미널 창 제목을 설정합니다. 다음 실행부터 적용됩니다.",
        (L::Jp, "title.enabled") => "Horon がターミナルのウィンドウタイトルを設定します。次回起動から反映されます。",
        (L::Zh, "title.enabled") => "允许 Horon 设置终端窗口标题，下次启动生效。",
        (L::Es, "title.enabled") => "Permite a Horon nombrar la ventana del terminal en el próximo inicio.",

        (L::En, "title.state") => {
            "Append running, waiting or idle to the window title; off keeps the session name alone."
        }
        (L::Ko, "title.state") => "창 제목 뒤에 실행/대기 상태를 붙입니다. 끄면 세션 이름만 표시합니다.",
        (L::Jp, "title.state") => "ウィンドウ題名に実行・待機状態を追加します。オフでセッション名のみ表示します。",
        (L::Zh, "title.state") => "在窗口标题末尾附加运行/等待/空闲状态；关闭则仅显示会话名。",
        (L::Es, "title.state") => "Añade el estado al título de la ventana; desactivado muestra solo la sesión.",

        (L::En, "statusline.preset") => "Named arrangement of the status line segments.",
        (L::Ko, "statusline.preset") => "상태줄 항목의 기본 배치 프리셋을 고릅니다.",
        (L::Jp, "statusline.preset") => "ステータス行セグメントの配置プリセットを選択します。",
        (L::Zh, "statusline.preset") => "状态栏分段的预设排列方式。",
        (L::Es, "statusline.preset") => "Disposición predefinida de la barra de estado.",

        (L::En, "statusline.left") => "Segments drawn from the left, in order.",
        (L::Ko, "statusline.left") => "상태줄 왼쪽부터 순서대로 표시할 항목 목록입니다.",
        (L::Jp, "statusline.left") => "ステータス行の左側から順に描画するセグメント。",
        (L::Zh, "statusline.left") => "按顺序从左侧绘制的状态栏分段。",
        (L::Es, "statusline.left") => "Segmentos dibujados desde la izquierda, en orden.",

        (L::En, "statusline.right") => "Segments drawn from the right, in order.",
        (L::Ko, "statusline.right") => "상태줄 오른쪽부터 순서대로 표시할 항목 목록입니다.",
        (L::Jp, "statusline.right") => "ステータス行の右側から順に描画するセグメント。",
        (L::Zh, "statusline.right") => "按顺序从右侧绘制的状态栏分段。",
        (L::Es, "statusline.right") => "Segmentos dibujados desde la derecha, en orden.",

        (L::En, "statusline.path_max") => {
            "Longest directory the path segment shows before it is shortened; 0 keeps it whole."
        }
        (L::Ko, "statusline.path_max") => "경로 항목을 줄이기 전 최대 길이입니다. 0이면 전체 경로를 표시합니다.",
        (L::Jp, "statusline.path_max") => "パス表示を省略するまでの最大文字数。0 で全文を表示します。",
        (L::Zh, "statusline.path_max") => "路径分段缩写前的最大长度，0 表示完整显示。",
        (L::Es, "statusline.path_max") => "Longitud máxima de ruta antes de acortar; 0 la muestra completa.",

        (L::En, "statusline.context_window") => {
            "Tokens the model can hold, overriding what the runtime reports for the context percentage; 0 uses the runtime's window."
        }
        (L::Ko, "statusline.context_window") => {
            "컨텍스트 비율 계산에 쓸 토큰 상한입니다. 0이면 런타임 보고 값을 사용합니다."
        }
        (L::Jp, "statusline.context_window") => {
            "コンテキスト割合の計算に使うトークン上限。0 でランタイム報告値を使用。"
        }
        (L::Zh, "statusline.context_window") => "计算上下文占比的 token 上限，0 表示使用运行时上报值。",
        (L::Es, "statusline.context_window") => {
            "Límite de tokens para el porcentaje de contexto; 0 usa el del runtime."
        }

        (L::En, "statusline.separator") => "Mark between the parts: the glyph set's own (`preset`), a dot, or a bar.",
        (L::Ko, "statusline.separator") => "상태줄 항목 사이 구분자: 기호 기본값(preset), 점(dot), 막대(bar).",
        (L::Jp, "statusline.separator") => "項目間の区切り記号: 既定(preset)、ドット(dot)、バー(bar)。",
        (L::Zh, "statusline.separator") => "分段之间的分隔符：符号默认（preset）、点（dot）或竖线（bar）。",
        (L::Es, "statusline.separator") => "Separador entre segmentos: preset, punto (dot) o barra (bar).",

        (L::En, "statusline.background") => {
            "The theme's bottom-line colour, or the terminal's own background unpainted."
        }
        (L::Ko, "statusline.background") => "상태줄에 테마 배경색을 칠할지 터미널 기본 배경을 쓸지 정합니다.",
        (L::Jp, "statusline.background") => "テーマのステータス行背景色を使うか、端末既定の背景を使います。",
        (L::Zh, "statusline.background") => "使用主题状态栏背景色，或保持终端原生背景。",
        (L::Es, "statusline.background") => "Usa el color de fondo del tema o deja el fondo nativo del terminal.",

        (L::En, "terminal.progress") => {
            "Report a turn's progress to the terminal's tab and taskbar (OSC 9;4), where the terminal supports it."
        }
        (L::Ko, "terminal.progress") => "지원 터미널의 탭과 작업 표시줄에 턴 진행률(OSC 9;4)을 보냅니다.",
        (L::Jp, "terminal.progress") => "対応端末のタブやタスクバーへ進捗(OSC 9;4)を通知します。",
        (L::Zh, "terminal.progress") => "在支持的终端中向标签页和任务栏报告回合进度（OSC 9;4）。",
        (L::Es, "terminal.progress") => "Reporta el progreso del turno a la pestaña del terminal (OSC 9;4).",

        (L::En, "terminal.program_status") => {
            "Report activity, input requests, completion and failures to Herdr or a terminal supporting OSC 7501. On by default in Herdr and Orca panes."
        }
        (L::Ko, "terminal.program_status") => {
            "Herdr 또는 OSC 7501 지원 터미널에 실행·입력 대기·완료·실패 상태를 보냅니다. Herdr와 Orca 창에서는 기본으로 켜집니다."
        }
        (L::Jp, "terminal.program_status") => {
            "Herdr または OSC 7501 対応端末に実行・入力待ち・完了・失敗を通知します。Herdr と Orca のペインでは既定で有効です。"
        }
        (L::Zh, "terminal.program_status") => {
            "向 Herdr 或支持 OSC 7501 的终端报告运行、等待输入、完成和失败状态。在 Herdr 和 Orca 窗格中默认开启。"
        }
        (L::Es, "terminal.program_status") => {
            "Informa de la actividad, las solicitudes de entrada, la finalización y los errores a Herdr o a terminales con OSC 7501. Se activa por defecto en los paneles de Herdr y Orca."
        }

        (L::En, "editor.submit_on_enter") => {
            "Off makes Enter insert a newline. Use Alt+S to send with the default keys."
        }
        (L::Ko, "editor.submit_on_enter") => "끄면 Enter가 줄바꿈을 입력하며 기본 키 기준 Alt+S로 전송합니다.",
        (L::Jp, "editor.submit_on_enter") => "オフにすると Enter は改行になり、既定キーでは Alt+S で送信します。",
        (L::Zh, "editor.submit_on_enter") => "关闭后按 Enter 换行，默认快捷键使用 Alt+S 发送。",
        (L::Es, "editor.submit_on_enter") => {
            "Desactivado hace que Enter inserte salto de línea; usa Alt+S para enviar."
        }

        (L::En, "editor.vim") => {
            "Edit the draft with Vim's normal, visual and insert modes. Esc leaves insert mode first, then stops the turn."
        }
        (L::Ko, "editor.vim") => {
            "Vim의 일반, 비주얼, 입력 모드로 초안을 편집합니다. Esc는 먼저 입력 모드를 끝내고, 그다음에 턴을 멈춥니다."
        }
        (L::Jp, "editor.vim") => {
            "Vim のノーマル、ビジュアル、挿入モードで下書きを編集します。Esc はまず挿入モードを終え、次にターンを止めます。"
        }
        (L::Zh, "editor.vim") => "使用 Vim 的普通、可视和插入模式编辑草稿。Esc 先退出插入模式，再停止当前回合。",
        (L::Es, "editor.vim") => {
            "Edita el borrador con los modos normal, visual e inserción de Vim. Esc sale primero de la inserción y después detiene el turno."
        }

        (L::En, "editor.suggestions") => {
            "Offer a ghost completion of the draft from drafts sent before this one; nothing leaves the client."
        }
        (L::Ko, "editor.suggestions") => "이전에 보낸 입력을 바탕으로 로컬 자동 완성 제안을 표시합니다.",
        (L::Jp, "editor.suggestions") => "過去の送信履歴から入力欄にローカル補完候補を表示します。",
        (L::Zh, "editor.suggestions") => "根据历史草稿在本地提供幽灵补全提示，不会发送到外部。",
        (L::Es, "editor.suggestions") => "Ofrece sugerencias locales desde borradores previos sin salir del cliente.",

        (L::En, "transcript.tool_output_lines") => {
            "Rows of a finished tool call's output shown under its line; 0 hides the preview."
        }
        (L::Ko, "transcript.tool_output_lines") => {
            "완료된 도구 호출 아래에 보여 줄 출력 줄 수입니다. 0이면 미리보기를 숨깁니다."
        }
        (L::Jp, "transcript.tool_output_lines") => {
            "完了したツール呼び出しの下に表示する出力行数。0 でプレビュー非表示。"
        }
        (L::Zh, "transcript.tool_output_lines") => "已完成工具调用下方显示的输出行数，0 隐藏预览。",
        (L::Es, "transcript.tool_output_lines") => {
            "Líneas de salida mostradas bajo cada herramienta; 0 oculta la vista previa."
        }

        (L::En, "transcript.show_tool_activity") => {
            "Draw the record of finished tool calls; off keeps a call that is running or waiting for approval visible."
        }
        (L::Ko, "transcript.show_tool_activity") => {
            "완료된 도구 호출 기록을 표시합니다. 꺼도 실행 중이거나 승인 대기 중인 호출은 보입니다."
        }
        (L::Jp, "transcript.show_tool_activity") => {
            "完了したツール呼び出し履歴を表示します。オフでも実行中・承認待ちは表示されます。"
        }
        (L::Zh, "transcript.show_tool_activity") => "显示已完成工具调用记录；关闭时运行中或待审批调用仍可见。",
        (L::Es, "transcript.show_tool_activity") => {
            "Muestra herramientas terminadas; las activas o en espera siempre se ven."
        }

        (L::En, "transcript.mouse_scroll") => {
            "Give the mouse wheel to the transcript; off keeps the terminal's own text selection."
        }
        (L::Ko, "transcript.mouse_scroll") => {
            "마우스 휠로 대화창을 스크롤합니다. 끄면 터미널 기본 선택 동작을 유지합니다."
        }
        (L::Jp, "transcript.mouse_scroll") => {
            "マウスホイールで会話をスクロールします。オフで端末標準の選択を維持します。"
        }
        (L::Zh, "transcript.mouse_scroll") => "允许鼠标滚轮滚动对话记录；关闭则保留终端原生文本选择。",
        (L::Es, "transcript.mouse_scroll") => {
            "Usa la rueda del ratón para la conversación; desactivado conserva la selección del terminal."
        }

        (L::En, "transcript.show_reasoning") => {
            "Keep the model's reasoning and thinking blocks in the transcript; off hides them as they stream."
        }
        (L::Ko, "transcript.show_reasoning") => {
            "모델의 추론·사고 블록을 대화창에 표시합니다. 끄면 스트리밍 중 숨깁니다."
        }
        (L::Jp, "transcript.show_reasoning") => "モデルの推論・思考ブロックを会話に表示します。オフで非表示にします。",
        (L::Zh, "transcript.show_reasoning") => "在对话记录中保留模型的推理与思考块；关闭则流式隐藏。",
        (L::Es, "transcript.show_reasoning") => {
            "Muestra el razonamiento del modelo en la conversación; desactivado lo oculta."
        }

        (L::En, "transcript.markdown") => "Render the model's Markdown; off draws its text with the markers as typed.",
        (L::Ko, "transcript.markdown") => "모델 응답의 Markdown을 렌더링합니다. 끄면 원문 기호 그대로 표시합니다.",
        (L::Jp, "transcript.markdown") => "応答の Markdown を整形表示します。オフで原文のまま表示します。",
        (L::Zh, "transcript.markdown") => "渲染模型的 Markdown 格式；关闭则按原始标记文本显示。",
        (L::Es, "transcript.markdown") => "Renderiza el Markdown del modelo; desactivado muestra el texto sin formato.",

        (L::En, "transcript.turn_usage") => {
            "Show each completed turn's speed, cache hit rate and elapsed time under it; off hides the footer."
        }
        (L::Ko, "transcript.turn_usage") => "완료된 턴 아래에 속도, 캐시 적중률, 소요 시간을 표시합니다.",
        (L::Jp, "transcript.turn_usage") => "完了したターンの下に速度・キャッシュヒット率・経過時間を表示します。",
        (L::Zh, "transcript.turn_usage") => "在每轮结束后显示输出速度、缓存命中率与耗时。",
        (L::Es, "transcript.turn_usage") => "Muestra velocidad, caché y duración bajo cada turno completado.",

        (L::En, "transcript.work_notes") => {
            "Show a few live notes about tools and background jobs while a turn runs; off keeps the transcript unchanged."
        }
        (L::Ko, "transcript.work_notes") => "턴 실행 중 도구와 백그라운드 작업의 실시간 요약을 표시합니다.",
        (L::Jp, "transcript.work_notes") => "ターン実行中にツールやバックグラウンド作業のライブメモを表示します。",
        (L::Zh, "transcript.work_notes") => "回合运行时显示工具与后台任务的实时摘要备注。",
        (L::Es, "transcript.work_notes") => "Muestra notas en vivo sobre herramientas y tareas durante el turno.",

        (L::En, "transcript.visual_blocks") => "Draw a diagram fence's one-line flow; off draws the fence as typed.",
        (L::Ko, "transcript.visual_blocks") => {
            "다이어그램 코드 블록을 시각화해 그립니다. 끄면 원문 코드 블록으로 표시합니다."
        }
        (L::Jp, "transcript.visual_blocks") => {
            "図ブロックを視覚化して描画します。オフで元のコードブロックのまま表示します。"
        }
        (L::Zh, "transcript.visual_blocks") => "以可视化流图绘制图表代码块；关闭则按原文本显示。",
        (L::Es, "transcript.visual_blocks") => "Dibuja bloques de diagramas; desactivado muestra el bloque tal cual.",

        (L::En, "transcript.charts") => {
            "Draw charts under numeric Markdown tables and in chart fences; off keeps tables and fences as text."
        }
        (L::Ko, "transcript.charts") => "숫자 Markdown 표 아래와 chart 코드 블록에 차트를 그립니다.",
        (L::Jp, "transcript.charts") => "数値 Markdown 表の下や chart ブロックにチャートを描画します。",
        (L::Zh, "transcript.charts") => "在数值 Markdown 表格下方及 chart 代码块中绘制图表。",
        (L::Es, "transcript.charts") => "Dibuja gráficos bajo tablas Markdown numéricas y en bloques chart.",

        (L::En, "models.shortlist") => {
            "Model ids the cycle keys step through, in this order; leave empty to disable cycling."
        }
        (L::Ko, "models.shortlist") => "모델 순환 단축키로 전환할 모델 ID 순서입니다. 비워 두면 순환이 꺼집니다.",
        (L::Jp, "models.shortlist") => "モデル切替キーで巡回するモデル ID の一覧。空にすると無効になります。",
        (L::Zh, "models.shortlist") => "快捷键轮换的模型 ID 顺序列表；留空则禁用轮换。",
        (L::Es, "models.shortlist") => "IDs de modelos para ciclar con atajos; vacío desactiva el ciclo.",

        (L::En, "voice.live_enabled") => {
            "Opt in to /live real-time voice sessions; off leaves only keyboard input and /voice."
        }
        (L::Ko, "voice.live_enabled") => "/live 실시간 음성 세션을 켭니다. 끄면 키보드 입력과 /voice만 사용합니다.",
        (L::Jp, "voice.live_enabled") => {
            "/live リアルタイム音声セッションを有効にします。オフではキーボードと /voice のみ。"
        }
        (L::Zh, "voice.live_enabled") => "启用 /live 实时语音会话；关闭则仅保留键盘输入与 /voice。",
        (L::Es, "voice.live_enabled") => "Activa sesiones de voz en vivo /live; desactivado deja teclado y /voice.",

        (L::En, "voice.live_adapter") => {
            "External live-audio adapter label (for example `command`); empty leaves live mode disabled."
        }
        (L::Ko, "voice.live_adapter") => "외부 실시간 음성 어댑터 이름(예: command). 비어 있으면 비활성화됩니다.",
        (L::Jp, "voice.live_adapter") => "外部ライブ音声アダプタ名(例: command)。空の場合は無効です。",
        (L::Zh, "voice.live_adapter") => "外部实时语音适配器名称（如 command）；留空则禁用。",
        (L::Es, "voice.live_adapter") => "Etiqueta del adaptador de voz externo (p. ej. command); vacío desactiva.",

        (L::En, "voice.live_endpoint") => {
            "User-configured live voice URL (`ws://`, `wss://`, `http://`, `https://`, `unix://`); no built-in third-party endpoint."
        }
        (L::Ko, "voice.live_endpoint") => "직접 지정한 실시간 음성 URL(ws://, wss://, http://, https://, unix://).",
        (L::Jp, "voice.live_endpoint") => "ユーザー設定のライブ音声 URL (ws://, wss://, http://, https://, unix://)。",
        (L::Zh, "voice.live_endpoint") => "用户配置的实时语音 URL（ws://、wss://、http://、https://、unix://）。",
        (L::Es, "voice.live_endpoint") => "URL configurada de voz en vivo (ws://, wss://, http://, https://, unix://).",

        (L::En, "voice.live_api_key_env") => {
            "Environment variable name holding the credential passed to `voice.live_command` as HORON_LIVE_API_KEY."
        }
        (L::Ko, "voice.live_api_key_env") => {
            "voice.live_command에 HORON_LIVE_API_KEY로 전달할 자격 증명 환경변수 이름입니다."
        }
        (L::Jp, "voice.live_api_key_env") => {
            "voice.live_command へ HORON_LIVE_API_KEY として渡す認証情報の環境変数名。"
        }
        (L::Zh, "voice.live_api_key_env") => "存放凭证的环境变量名，将以 HORON_LIVE_API_KEY 传给 voice.live_command。",
        (L::Es, "voice.live_api_key_env") => "Variable de entorno con la credencial pasada como HORON_LIVE_API_KEY.",

        (L::En, "voice.live_model") => "Optional model id forwarded to the external live voice adapter.",
        (L::Ko, "voice.live_model") => "외부 실시간 음성 어댑터로 전달할 선택적 모델 ID입니다.",
        (L::Jp, "voice.live_model") => "外部ライブ音声アダプタに渡す任意のモデル ID。",
        (L::Zh, "voice.live_model") => "转发给外部实时语音适配器的可选模型 ID。",
        (L::Es, "voice.live_model") => "ID de modelo opcional enviado al adaptador de voz externo.",

        (L::En, "voice.live_command") => "Executable and arguments of the opt-in JSONL live voice adapter subprocess.",
        (L::Ko, "voice.live_command") => "JSONL 실시간 음성 어댑터 하위 프로세스의 실행 파일과 인자입니다.",
        (L::Jp, "voice.live_command") => "JSONL ライブ音声アダプタ子プロセスの実行ファイルと引数。",
        (L::Zh, "voice.live_command") => "JSONL 实时语音适配器子进程的可执行文件与参数。",
        (L::Es, "voice.live_command") => "Ejecutable y argumentos del subproceso adaptador JSONL de voz en vivo.",

        (L::En, "voice.live_fallback_to_text") => {
            "Return seamlessly to the text composer and attached session when live audio stops or disconnects."
        }
        (L::Ko, "voice.live_fallback_to_text") => {
            "실시간 음성이 중단되거나 끊기면 텍스트 입력창으로 자연스럽게 복귀합니다."
        }
        (L::Jp, "voice.live_fallback_to_text") => "ライブ音声が停止・切断された際にテキスト入力へ自然に戻ります。",
        (L::Zh, "voice.live_fallback_to_text") => "实时语音停止或断开时无缝切回文本输入框。",
        (L::Es, "voice.live_fallback_to_text") => {
            "Vuelve sin cortes al editor de texto si el audio en vivo se detiene."
        }

        (L::En, "memory.backend") => {
            "Where this machine keeps memory: chooses one store for new and running sessions and saves it in the daemon configuration."
        }
        (L::Ko, "memory.backend") => {
            "메모리 저장 백엔드를 선택해 새 세션과 실행 중 세션에 적용하고 데몬 설정에 저장합니다."
        }
        (L::Jp, "memory.backend") => {
            "メモリ保存バックエンドを選択し、新規・実行中セッションへ適用してデーモン設定に保存します。"
        }
        (L::Zh, "memory.backend") => "选择本机记忆存储后端，应用于新建与运行中的会话并保存到守护进程配置。",
        (L::Es, "memory.backend") => {
            "Elige el backend de memoria para sesiones nuevas y activas y lo guarda en el daemon."
        }

        _ => return None,
    };
    Some(value)
}
