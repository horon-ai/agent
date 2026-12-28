//! Words of the reports that answer `/info`, `/auth`, `/agents` and the like.
//!
//! The daemon names a field with a key and the client reads the key as English
//! words. A word that is not here is drawn as it came: a newer daemon may send
//! fields this client has never heard of.

use horon_agent_tool_types::Language;

/// `english` in `lang`, or `english` itself when it has no translation here.
pub fn word(lang: Language, english: &str) -> &str {
    let Some((_, [ko, jp, zh, es])) = WORDS.iter().find(|(word, _)| *word == english) else {
        return english;
    };
    match lang {
        Language::En => english,
        Language::Ko => ko,
        Language::Jp => jp,
        Language::Zh => zh,
        Language::Es => es,
    }
}

/// English, then Korean, Japanese, Chinese and Spanish.
const WORDS: &[(&str, [&str; 4])] = &[
    (
        "session info",
        ["세션 정보", "セッション情報", "会话信息", "Información de la sesión"],
    ),
    (
        "runtime authentication",
        [
            "런타임 인증",
            "ランタイム認証",
            "运行时认证",
            "Autenticación del runtime",
        ],
    ),
    (
        "provider transport",
        [
            "제공자 전송 방식",
            "プロバイダーの通信方式",
            "提供商传输方式",
            "Transporte del proveedor",
        ],
    ),
    (
        "service tier",
        ["서비스 등급", "サービス階層", "服务等级", "Nivel de servicio"],
    ),
    ("advisor", ["조언자", "アドバイザー", "顾问", "Asesor"]),
    (
        "automatic judge",
        ["자동 판정", "自動判定", "自动评判", "Juez automático"],
    ),
    (
        "automatic review",
        ["자동 리뷰", "自動レビュー", "自动审查", "Revisión automática"],
    ),
    (
        "agent models",
        [
            "에이전트 모델",
            "エージェントのモデル",
            "代理模型",
            "Modelos de los agentes",
        ],
    ),
    (
        "subagent model",
        [
            "하위 에이전트 모델",
            "サブエージェントのモデル",
            "子代理模型",
            "Modelo de subagentes",
        ],
    ),
    ("swarm", ["스웜", "スウォーム", "群组", "Enjambre"]),
    (
        "work observations",
        ["작업 관찰", "作業の観察", "工作观察", "Observaciones del trabajo"],
    ),
    (
        "approval mode",
        ["승인 방식", "承認モード", "批准模式", "Modo de aprobación"],
    ),
    (
        "autojudge enabled",
        [
            "자동 판정 사용",
            "自動判定の使用",
            "启用自动评判",
            "Juez automático activo",
        ],
    ),
    (
        "No review starts by itself yet. /review starts one.",
        [
            "아직 리뷰가 저절로 시작되지는 않습니다. /review로 시작하세요.",
            "レビューはまだ自動では始まりません。/review で始めてください。",
            "目前审查不会自动开始。请用 /review 开始。",
            "Ninguna revisión empieza sola todavía. /review inicia una.",
        ],
    ),
    (
        "autoreview enabled",
        [
            "자동 리뷰 사용",
            "自動レビューの使用",
            "启用自动审查",
            "Revisión automática activa",
        ],
    ),
    (
        "context window",
        ["컨텍스트 창", "コンテキスト枠", "上下文窗口", "Ventana de contexto"],
    ),
    (
        "memory backend",
        ["메모리 백엔드", "メモリバックエンド", "记忆后端", "Backend de memoria"],
    ),
    (
        "session allows memory",
        [
            "이 세션의 메모리 사용",
            "このセッションのメモリ使用",
            "此会话允许记忆",
            "La sesión permite memoria",
        ],
    ),
    ("model", ["모델", "モデル", "模型", "Modelo"]),
    ("models", ["모델 목록", "モデル一覧", "模型列表", "Modelos"]),
    (
        "default model",
        ["기본 모델", "既定のモデル", "默认模型", "Modelo predeterminado"],
    ),
    ("provider", ["제공자", "プロバイダー", "提供商", "Proveedor"]),
    (
        "reasoning effort",
        ["추론 강도", "推論の強さ", "推理强度", "Esfuerzo de razonamiento"],
    ),
    ("session id", ["세션 ID", "セッション ID", "会话 ID", "ID de la sesión"]),
    (
        "swarm enabled",
        ["스웜 사용", "スウォームの使用", "启用群组", "Enjambre activo"],
    ),
    ("swarm id", ["스웜 ID", "スウォーム ID", "群组 ID", "ID del enjambre"]),
    ("transport", ["전송 방식", "通信方式", "传输方式", "Transporte"]),
    (
        "working dir",
        ["작업 디렉터리", "作業ディレクトリ", "工作目录", "Directorio de trabajo"],
    ),
    (
        "last usage",
        ["마지막 사용량", "直近の使用量", "最近用量", "Último uso"],
    ),
    (
        "token usage totals",
        [
            "누적 토큰 사용량",
            "累計トークン使用量",
            "累计 token 用量",
            "Uso total de tokens",
        ],
    ),
    (
        "input tokens",
        ["입력 토큰", "入力トークン", "输入 token", "Tokens de entrada"],
    ),
    (
        "output tokens",
        ["출력 토큰", "出力トークン", "输出 token", "Tokens de salida"],
    ),
    (
        "cache creation input tokens",
        [
            "캐시 쓰기 토큰",
            "キャッシュ書き込みトークン",
            "缓存写入 token",
            "Tokens de escritura en caché",
        ],
    ),
    (
        "cache read input tokens",
        [
            "캐시 읽기 토큰",
            "キャッシュ読み取りトークン",
            "缓存读取 token",
            "Tokens leídos de caché",
        ],
    ),
    (
        "messages with token usage",
        [
            "사용량이 기록된 메시지",
            "使用量のあるメッセージ",
            "有用量记录的消息",
            "Mensajes con uso registrado",
        ],
    ),
    (
        "openai compatible credentials",
        [
            "OpenAI 호환 자격 증명",
            "OpenAI 互換の資格情報",
            "OpenAI 兼容凭据",
            "Credenciales compatibles con OpenAI",
        ],
    ),
    ("profiles", ["프로필", "プロファイル", "配置", "Perfiles"]),
    ("base url", ["기본 URL", "ベース URL", "基础 URL", "URL base"]),
    ("scope", ["범위", "範囲", "范围", "Ámbito"]),
    ("enabled", ["사용", "使用", "启用", "Activo"]),
    (
        "default enabled",
        ["기본값", "既定値", "默认值", "Valor predeterminado"],
    ),
    (
        "config default",
        ["설정 기본값", "設定の既定値", "配置默认值", "Valor de la configuración"],
    ),
    ("defaults", ["기본값", "既定値", "默认值", "Valores predeterminados"]),
    ("overrides", ["직접 지정", "個別指定", "单独指定", "Valores propios"]),
    ("role", ["역할", "役割", "角色", "Función"]),
    ("memory", ["메모리", "メモリ", "记忆", "Memoria"]),
    ("review", ["리뷰", "レビュー", "审查", "Revisión"]),
    ("judge", ["판정", "判定", "评判", "Juez"]),
    ("ambient", ["앰비언트", "アンビエント", "环境模式", "Ambiente"]),
    ("recording", ["기록 중", "記録中", "正在记录", "Registrando"]),
    ("counts", ["횟수", "件数", "次数", "Recuentos"]),
    ("limits", ["한도", "上限", "上限", "Límites"]),
    ("notes", ["메모", "メモ", "笔记", "Notas"]),
    ("session", ["세션", "セッション", "会话", "Sesión"]),
    (
        "configured hooks",
        ["설정된 훅", "設定されたフック", "已配置的钩子", "Hooks configurados"],
    ),
    ("yes", ["예", "はい", "是", "sí"]),
    ("no", ["아니요", "いいえ", "否", "no"]),
    ("hidden", ["숨김", "非表示", "已隐藏", "oculto"]),
    ("recorded", ["기록함", "記録済み", "已记录", "Registradas"]),
    ("dropped", ["버림", "破棄", "已丢弃", "Descartadas"]),
    ("repeated", ["반복", "繰り返し", "重复", "Repetidas"]),
    ("retained", ["보관 중", "保持中", "保留中", "Conservadas"]),
    ("chars", ["글자 수", "文字数", "字符数", "Caracteres"]),
    (
        "api key env",
        [
            "API 키 환경 변수",
            "API キーの環境変数",
            "API 密钥环境变量",
            "Variable de la clave API",
        ],
    ),
    ("key", ["키", "キー", "密钥", "Clave"]),
];
