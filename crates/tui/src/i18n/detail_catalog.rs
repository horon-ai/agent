//! Five-language (`en`, `ko`, `jp`, `zh`, `es`) catalog for picker previews
//! (`/timezone`, `/effort`, `/model`) and `/pin`, `/unpin`, `/artifact`
//! notices and refusals.
//!
//! `Language::En` preserves the exact existing English wording byte for byte.

use horon_agent_tool_types::Language;

/// One localizable picker preview, command notice, or refusal entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DetailKey {
    TimezoneFollowDevice,
    TimezoneSourceDevice,
    TimezoneIana,
    TimezoneLocalTime,
    EffortUnknown,
    EffortDescNone,
    EffortDescMinimal,
    EffortDescLow,
    EffortDescMedium,
    EffortDescHigh,
    EffortDescXhigh,
    EffortDescMax,
    EffortCurrentPrefix,
    EffortLadderEmpty,
    ModelPreviewModel,
    ModelPreviewProvider,
    ModelPreviewCurrent,
    ModelPreviewNotCurrent,
    ModelPreviewShortlistEntry,
    ModelPreviewNotInShortlistCurrent,
    ModelPreviewNotInShortlist,
    ModelPreviewEnterSwitches,
    ModelCycleNoneReturned,
    PinsNoSession,
    PinsPinned,
    PinsUnpinned,
    PinsAlreadyPinned,
    PinsNotPinned,
    PinsWriteFailed,
    ArtifactPrefix,
    ArtifactEmpty,
    ArtifactOpenedCopy,
    ArtifactListHeader,
    ArtifactListMore,
    ArtifactRefusalNoSession,
    ArtifactRefusalRemoteSession,
    ArtifactRefusalBadSession,
    ArtifactRefusalNotAnArtifact,
    ArtifactRefusalNotAnId,
    ArtifactRefusalMissing,
    ArtifactRefusalNotAFile,
    ArtifactRefusalLinked,
    ArtifactRefusalNotADirectory,
    ArtifactRefusalStore,
    BridgeModelSet,
    BridgeModelUnlisted,
    BridgeModelClosest,
    BridgeContextCleared,
    BridgeCompacted,
    BridgeCompactNothing,
    BridgeCompactFailed,
    BridgeCompactCancelled,
    BridgeSessionArchived,
    BridgeSessionRestored,
    SideAtNeedsArgs,
    SideAskQuestion,
    SideDisconnected,
    SideAlreadyOpen,
    SideNoSession,
    TimezoneStatusLine,
    TimezoneSetLine,
    TimezoneSourceDetected,
    TimezoneSourceUser,
    TimezoneSessionDisconnected,
    TimezoneUsage,
    TimezonePickerEmpty,
    SessionInfoDisconnected,
    SessionDeleteNone,
    SessionPinUnsupported,
    SessionUsage,
    CommandTakesNoArgs,
    SwarmListDisconnected,
    SwarmCmdDisconnected,
    RenameInvalidTitle,
    SessionChangeTurnRunning,
    SessionChangeHeldPending,
    SessionChangeDisconnected,
    RecordStarted,
    RecordStatusLine,
    RecordStopped,
    ReplayNoRecordings,
    ReplayEmptyFile,
    ReplayHeader,
    ReplayEnded,
    ReplayStateLine,
    ReplayWordPaused,
    ReplayWordResumed,
    ReplayWordStopped,
    ReplaySeekedLine,
    ReplaySpeedLine,
    HideThinkingNotice,
    HideThinkingKeyShows,
    HideThinkingUnbound,
    McpDisconnected,
    ImageInCommand,
    ThinkingShown,
    ThinkingHidden,
    RetryDisconnected,
    RetryTurnRunning,
    RetryContinuing,
    TurnInterrupted,
    VoiceUsage,
    VoiceConsentPrompt,
    VoiceConsentRecorded,
    VoiceConsentForgotten,
    VoiceCancelled,
    VoicePlaybackStopped,
    VoiceNothingRunning,
    VoiceRecognizing,
    VoiceSayNeedsText,
    VoiceSpeakingLocally,
    VoiceNoAnswerToRead,
    VoiceNoSpeechRecognized,
    LiveUsage,
    LiveConsentPrompt,
    LiveConsentRecorded,
    LiveConsentForgotten,
    LiveStopped,
    LiveLeft,
    LiveConnecting,
    LiveCapturing,
    LiveCaptureFinishing,
    LiveCaptureDiscarded,
    LiveCaptureCancelled,
}

/// Look up `key` in `lang`; returns `None` when not translated so callers fall
/// back to English.
pub fn lookup(lang: Language, key: DetailKey) -> Option<&'static str> {
    use DetailKey as K;
    use Language as L;
    let text = match (lang, key) {
        // --- /timezone picker preview ---
        (L::En, K::TimezoneFollowDevice) => "Follow device timezone: {label}",
        (L::Ko, K::TimezoneFollowDevice) => "기기 시간대 따름: {label}",
        (L::Jp, K::TimezoneFollowDevice) => "端末のタイムゾーンに従う: {label}",
        (L::Zh, K::TimezoneFollowDevice) => "跟随设备时区: {label}",
        (L::Es, K::TimezoneFollowDevice) => "Seguir la zona horaria del dispositivo: {label}",

        (L::En, K::TimezoneSourceDevice) => "Source: {badge} (falls back to UTC if unavailable)",
        (L::Ko, K::TimezoneSourceDevice) => "출처: {badge} (감지할 수 없으면 UTC 사용)",
        (L::Jp, K::TimezoneSourceDevice) => "取得元: {badge} (取得できない場合は UTC)",
        (L::Zh, K::TimezoneSourceDevice) => "来源: {badge} (无法检测时回退到 UTC)",
        (L::Es, K::TimezoneSourceDevice) => "Origen: {badge} (usa UTC si no está disponible)",

        (L::En, K::TimezoneIana) => "IANA timezone: {name} (UTC{offset})",
        (L::Ko, K::TimezoneIana) => "IANA 시간대: {name} (UTC{offset})",
        (L::Jp, K::TimezoneIana) => "IANA タイムゾーン: {name} (UTC{offset})",
        (L::Zh, K::TimezoneIana) => "IANA 时区: {name} (UTC{offset})",
        (L::Es, K::TimezoneIana) => "Zona horaria IANA: {name} (UTC{offset})",

        (L::En, K::TimezoneLocalTime) => "Current local time: {time}",
        (L::Ko, K::TimezoneLocalTime) => "현재 현지 시각: {time}",
        (L::Jp, K::TimezoneLocalTime) => "現在の現地時刻: {time}",
        (L::Zh, K::TimezoneLocalTime) => "当前当地时间: {time}",
        (L::Es, K::TimezoneLocalTime) => "Hora local actual: {time}",

        // --- /effort ---
        (L::En, K::EffortUnknown) => "unknown reasoning effort `{name}`; use one of {ladder}",
        (L::Ko, K::EffortUnknown) => "알 수 없는 추론 강도 `{name}`입니다. 다음 중 하나를 사용하세요: {ladder}",
        (L::Jp, K::EffortUnknown) => "不明な推論レベル `{name}` です。次から選んでください: {ladder}",
        (L::Zh, K::EffortUnknown) => "未知的推理强度 `{name}`；请使用以下之一: {ladder}",
        (L::Es, K::EffortUnknown) => "esfuerzo de razonamiento desconocido `{name}`; usa uno de {ladder}",

        (L::En, K::EffortDescNone) => "no reasoning before the answer",
        (L::Ko, K::EffortDescNone) => "응답 전 추론 없음",
        (L::Jp, K::EffortDescNone) => "回答前の推論なし",
        (L::Zh, K::EffortDescNone) => "回答前不进行推理",
        (L::Es, K::EffortDescNone) => "sin razonamiento antes de responder",

        (L::En, K::EffortDescMinimal) => "the least reasoning this provider allows",
        (L::Ko, K::EffortDescMinimal) => "제공자가 허용하는 최소 추론",
        (L::Jp, K::EffortDescMinimal) => "プロバイダが許容する最小の推論",
        (L::Zh, K::EffortDescMinimal) => "该提供商允许的最低推理强度",
        (L::Es, K::EffortDescMinimal) => "el menor razonamiento permitido por este proveedor",

        (L::En, K::EffortDescLow) => "a little reasoning before answering",
        (L::Ko, K::EffortDescLow) => "응답 전 가벼운 추론",
        (L::Jp, K::EffortDescLow) => "回答前に軽い推論",
        (L::Zh, K::EffortDescLow) => "回答前进行少量推理",
        (L::Es, K::EffortDescLow) => "un poco de razonamiento antes de responder",

        (L::En, K::EffortDescMedium) => "the provider's own balance",
        (L::Ko, K::EffortDescMedium) => "제공자 기본 균형",
        (L::Jp, K::EffortDescMedium) => "プロバイダの標準バランス",
        (L::Zh, K::EffortDescMedium) => "提供商默认平衡",
        (L::Es, K::EffortDescMedium) => "equilibrio predeterminado del proveedor",

        (L::En, K::EffortDescHigh) => "more reasoning, and slower answers",
        (L::Ko, K::EffortDescHigh) => "더 깊은 추론, 응답은 느려짐",
        (L::Jp, K::EffortDescHigh) => "より深い推論（回答は遅め）",
        (L::Zh, K::EffortDescHigh) => "更充分的推理，响应更慢",
        (L::Es, K::EffortDescHigh) => "más razonamiento y respuestas más lentas",

        (L::En, K::EffortDescXhigh) => "a lot of reasoning for hard questions",
        (L::Ko, K::EffortDescXhigh) => "어려운 문제를 위한 높은 추론",
        (L::Jp, K::EffortDescXhigh) => "難問向けの高度な推論",
        (L::Zh, K::EffortDescXhigh) => "用于难题的大量推理",
        (L::Es, K::EffortDescXhigh) => "mucho razonamiento para preguntas difíciles",

        (L::En, K::EffortDescMax) => "the most reasoning this provider allows",
        (L::Ko, K::EffortDescMax) => "제공자가 허용하는 최대 추론",
        (L::Jp, K::EffortDescMax) => "プロバイダが許容する最大の推論",
        (L::Zh, K::EffortDescMax) => "该提供商允许的最大推理强度",
        (L::Es, K::EffortDescMax) => "el máximo razonamiento permitido por este proveedor",

        (L::En, K::EffortCurrentPrefix) => "current, {desc}",
        (L::Ko, K::EffortCurrentPrefix) => "현재, {desc}",
        (L::Jp, K::EffortCurrentPrefix) => "現在、{desc}",
        (L::Zh, K::EffortCurrentPrefix) => "当前，{desc}",
        (L::Es, K::EffortCurrentPrefix) => "actual, {desc}",

        (L::En, K::EffortLadderEmpty) => "the ladder is empty",
        (L::Ko, K::EffortLadderEmpty) => "추론 강도 목록이 비어 있습니다",
        (L::Jp, K::EffortLadderEmpty) => "推論レベル一覧が空です",
        (L::Zh, K::EffortLadderEmpty) => "推理强度列表为空",
        (L::Es, K::EffortLadderEmpty) => "la lista de niveles está vacía",

        // --- /model picker preview ---
        (L::En, K::ModelPreviewModel) => "model: {model}",
        (L::Ko, K::ModelPreviewModel) => "모델: {model}",
        (L::Jp, K::ModelPreviewModel) => "モデル: {model}",
        (L::Zh, K::ModelPreviewModel) => "模型: {model}",
        (L::Es, K::ModelPreviewModel) => "modelo: {model}",

        (L::En, K::ModelPreviewProvider) => "provider: {provider}",
        (L::Ko, K::ModelPreviewProvider) => "제공자: {provider}",
        (L::Jp, K::ModelPreviewProvider) => "プロバイダ: {provider}",
        (L::Zh, K::ModelPreviewProvider) => "提供商: {provider}",
        (L::Es, K::ModelPreviewProvider) => "proveedor: {provider}",

        (L::En, K::ModelPreviewCurrent) => "the current model of this session",
        (L::Ko, K::ModelPreviewCurrent) => "이 세션의 현재 모델입니다",
        (L::Jp, K::ModelPreviewCurrent) => "このセッションの現在のモデルです",
        (L::Zh, K::ModelPreviewCurrent) => "当前会话正在使用的模型",
        (L::Es, K::ModelPreviewCurrent) => "el modelo actual de esta sesión",

        (L::En, K::ModelPreviewNotCurrent) => "not the current model",
        (L::Ko, K::ModelPreviewNotCurrent) => "현재 사용 중인 모델이 아닙니다",
        (L::Jp, K::ModelPreviewNotCurrent) => "現在のモデルではありません",
        (L::Zh, K::ModelPreviewNotCurrent) => "不是当前使用的模型",
        (L::Es, K::ModelPreviewNotCurrent) => "no es el modelo actual",

        (L::En, K::ModelPreviewShortlistEntry) => "models.shortlist entry {n}",
        (L::Ko, K::ModelPreviewShortlistEntry) => "models.shortlist {n}번째 항목",
        (L::Jp, K::ModelPreviewShortlistEntry) => "models.shortlist の {n} 番目",
        (L::Zh, K::ModelPreviewShortlistEntry) => "models.shortlist 第 {n} 项",
        (L::Es, K::ModelPreviewShortlistEntry) => "entrada {n} de models.shortlist",

        (L::En, K::ModelPreviewNotInShortlistCurrent) => {
            "not in models.shortlist; the next cycle starts at its near end"
        }
        (L::Ko, K::ModelPreviewNotInShortlistCurrent) => {
            "models.shortlist에 없습니다. 다음 순환은 목록 끝에서 시작합니다"
        }
        (L::Jp, K::ModelPreviewNotInShortlistCurrent) => {
            "models.shortlist に含まれません。次の切替は近い端から始まります"
        }
        (L::Zh, K::ModelPreviewNotInShortlistCurrent) => "不在 models.shortlist 中；下次循环将从列表近端开始",
        (L::Es, K::ModelPreviewNotInShortlistCurrent) => {
            "no está en models.shortlist; el siguiente ciclo empieza por el extremo cercano"
        }

        (L::En, K::ModelPreviewNotInShortlist) => "not in models.shortlist",
        (L::Ko, K::ModelPreviewNotInShortlist) => "models.shortlist에 없습니다",
        (L::Jp, K::ModelPreviewNotInShortlist) => "models.shortlist に含まれません",
        (L::Zh, K::ModelPreviewNotInShortlist) => "不在 models.shortlist 中",
        (L::Es, K::ModelPreviewNotInShortlist) => "no está en models.shortlist",

        (L::En, K::ModelPreviewEnterSwitches) => "enter switches this session to {model}",
        (L::Ko, K::ModelPreviewEnterSwitches) => "enter로 이 세션의 모델을 {model}(으)로 바꿉니다",
        (L::Jp, K::ModelPreviewEnterSwitches) => "enter でこのセッションを {model} に切り替えます",
        (L::Zh, K::ModelPreviewEnterSwitches) => "按 enter 将此会话切换为 {model}",
        (L::Es, K::ModelPreviewEnterSwitches) => "enter cambia esta sesión a {model}",

        (L::En, K::ModelCycleNoneReturned) => "the harness returned no models to cycle",
        (L::Ko, K::ModelCycleNoneReturned) => "데몬이 순환할 모델 목록을 반환하지 않았습니다",
        (L::Jp, K::ModelCycleNoneReturned) => "ハーネスから切り替え可能なモデルが返されませんでした",
        (L::Zh, K::ModelCycleNoneReturned) => "后台服务未返回可循环切换的模型",
        (L::Es, K::ModelCycleNoneReturned) => "el servicio no devolvió modelos para alternar",

        // --- /pin & /unpin ---
        (L::En, K::PinsNoSession) => "pins: no session is attached; name one with /{cmd} <id>",
        (L::Ko, K::PinsNoSession) => "고정: 연결된 세션이 없습니다. /{cmd} <id>로 지정하세요",
        (L::Jp, K::PinsNoSession) => "ピン: セッションに接続していません。/{cmd} <id> で指定してください",
        (L::Zh, K::PinsNoSession) => "置顶: 未连接会话；请使用 /{cmd} <id> 指定",
        (L::Es, K::PinsNoSession) => "fijar: no hay ninguna sesión conectada; indica una con /{cmd} <id>",

        (L::En, K::PinsPinned) => "pinned {label}",
        (L::Ko, K::PinsPinned) => "{label} 세션을 고정했습니다",
        (L::Jp, K::PinsPinned) => "{label} をピン留めしました",
        (L::Zh, K::PinsPinned) => "已置顶 {label}",
        (L::Es, K::PinsPinned) => "sesión fijada: {label}",

        (L::En, K::PinsUnpinned) => "unpinned {label}",
        (L::Ko, K::PinsUnpinned) => "{label} 세션 고정을 해제했습니다",
        (L::Jp, K::PinsUnpinned) => "{label} のピン留めを解除しました",
        (L::Zh, K::PinsUnpinned) => "已取消置顶 {label}",
        (L::Es, K::PinsUnpinned) => "sesión desfijada: {label}",

        (L::En, K::PinsAlreadyPinned) => "{label} is already pinned",
        (L::Ko, K::PinsAlreadyPinned) => "{label}은(는) 이미 고정되어 있습니다",
        (L::Jp, K::PinsAlreadyPinned) => "{label} はすでにピン留めされています",
        (L::Zh, K::PinsAlreadyPinned) => "{label} 已处于置顶状态",
        (L::Es, K::PinsAlreadyPinned) => "{label} ya está fijada",

        (L::En, K::PinsNotPinned) => "{label} is not pinned",
        (L::Ko, K::PinsNotPinned) => "{label}은(는) 고정되어 있지 않습니다",
        (L::Jp, K::PinsNotPinned) => "{label} はピン留めされていません",
        (L::Zh, K::PinsNotPinned) => "{label} 未置顶",
        (L::Es, K::PinsNotPinned) => "{label} no está fijada",

        (L::En, K::PinsWriteFailed) => "pins: {fault}; the list and the pin are unchanged",
        (L::Ko, K::PinsWriteFailed) => "고정: {fault}. 목록과 고정 상태는 변경되지 않았습니다",
        (L::Jp, K::PinsWriteFailed) => "ピン: {fault}。一覧とピン状態は変更されていません",
        (L::Zh, K::PinsWriteFailed) => "置顶: {fault}；列表和置顶状态未更改",
        (L::Es, K::PinsWriteFailed) => "fijar: {fault}; la lista y el estado de fijado no cambiaron",

        // --- /artifact ---
        (L::En, K::ArtifactPrefix) => "artifact: {reason}",
        (L::Ko, K::ArtifactPrefix) => "아티팩트: {reason}",
        (L::Jp, K::ArtifactPrefix) => "アーティファクト: {reason}",
        (L::Zh, K::ArtifactPrefix) => "产物: {reason}",
        (L::Es, K::ArtifactPrefix) => "artefacto: {reason}",

        (L::En, K::ArtifactEmpty) => "artifact: this session has no retained artifacts",
        (L::Ko, K::ArtifactEmpty) => "아티팩트: 이 세션에 저장된 아티팩트가 없습니다",
        (L::Jp, K::ArtifactEmpty) => "アーティファクト: このセッションに保存されたアーティファクトはありません",
        (L::Zh, K::ArtifactEmpty) => "产物: 当前会话没有保留的产物",
        (L::Es, K::ArtifactEmpty) => "artefacto: esta sesión no tiene artefactos guardados",

        (L::En, K::ArtifactOpenedCopy) => "artifact: {name} opened as a private copy; the retained file is unchanged",
        (L::Ko, K::ArtifactOpenedCopy) => {
            "아티팩트: {name}을(를) 개인 사본으로 열었습니다. 원본 파일은 변경되지 않습니다"
        }
        (L::Jp, K::ArtifactOpenedCopy) => {
            "アーティファクト: {name} を個人コピーとして開きました。保存元のファイルは変更されません"
        }
        (L::Zh, K::ArtifactOpenedCopy) => "产物: 已以私有副本打开 {name}；保留的原文件未作修改",
        (L::Es, K::ArtifactOpenedCopy) => "artefacto: {name} abierto como copia privada; el archivo guardado no cambia",

        (L::En, K::ArtifactListHeader) => {
            "artifacts: open one with /artifact <id>, or paste its artifact://<id> pointer"
        }
        (L::Ko, K::ArtifactListHeader) => "아티팩트: /artifact <id>로 열거나 artifact://<id> 주소를 붙여 넣으세요",
        (L::Jp, K::ArtifactListHeader) => {
            "アーティファクト: /artifact <id> で開くか artifact://<id> を貼り付けてください"
        }
        (L::Zh, K::ArtifactListHeader) => "产物: 使用 /artifact <id> 打开，或粘贴 artifact://<id> 地址",
        (L::Es, K::ArtifactListHeader) => "artefactos: abre uno con /artifact <id> o pega su puntero artifact://<id>",

        (L::En, K::ArtifactListMore) => "  … {n} more",
        (L::Ko, K::ArtifactListMore) => "  … 외 {n}개",
        (L::Jp, K::ArtifactListMore) => "  … 他 {n} 件",
        (L::Zh, K::ArtifactListMore) => "  … 其余 {n} 项",
        (L::Es, K::ArtifactListMore) => "  … {n} más",

        (L::En, K::ArtifactRefusalNoSession) => "no session is attached; /artifact needs one",
        (L::Ko, K::ArtifactRefusalNoSession) => "연결된 세션이 없습니다. /artifact에는 세션이 필요합니다",
        (L::Jp, K::ArtifactRefusalNoSession) => "セッションに接続していません。/artifact にはセッションが必要です",
        (L::Zh, K::ArtifactRefusalNoSession) => "未连接会话；/artifact 需要先连接会话",
        (L::Es, K::ArtifactRefusalNoSession) => "no hay ninguna sesión conectada; /artifact necesita una",

        (L::En, K::ArtifactRefusalRemoteSession) => {
            "the session is behind an explicit socket or a remote bridge; only a local harness's artifacts open"
        }
        (L::Ko, K::ArtifactRefusalRemoteSession) => {
            "이 세션은 명시 소켓 또는 원격 브리지 뒤에 있습니다. 로컬 데몬의 아티팩트만 열 수 있습니다"
        }
        (L::Jp, K::ArtifactRefusalRemoteSession) => {
            "このセッションは明示ソケットまたはリモートブリッジ経由です。ローカルハーネスのアーティファクトのみ開けます"
        }
        (L::Zh, K::ArtifactRefusalRemoteSession) => "该会话位于显式套接字或远程桥接之后；只能打开本地后台服务的产物",
        (L::Es, K::ArtifactRefusalRemoteSession) => {
            "la sesión está detrás de un socket explícito o puente remoto; solo se abren artefactos locales"
        }

        (L::En, K::ArtifactRefusalBadSession) => "`{session}` is not a session id the store names",
        (L::Ko, K::ArtifactRefusalBadSession) => "`{session}`은(는) 저장소에서 허용하는 세션 ID 형식이 아닙니다",
        (L::Jp, K::ArtifactRefusalBadSession) => "`{session}` はストアで有効なセッション ID ではありません",
        (L::Zh, K::ArtifactRefusalBadSession) => "`{session}` 不是存储目录允许的会话 ID",
        (L::Es, K::ArtifactRefusalBadSession) => "`{session}` no es un id de sesión válido en el almacén",

        (L::En, K::ArtifactRefusalNotAnArtifact) => {
            "`{address}` is not an artifact address; use /artifact <id> or /artifact artifact://<id>"
        }
        (L::Ko, K::ArtifactRefusalNotAnArtifact) => {
            "`{address}`은(는) 아티팩트 주소가 아닙니다. /artifact <id> 또는 /artifact artifact://<id>를 사용하세요"
        }
        (L::Jp, K::ArtifactRefusalNotAnArtifact) => {
            "`{address}` はアーティファクトアドレスではありません。/artifact <id> または /artifact artifact://<id> を使ってください"
        }
        (L::Zh, K::ArtifactRefusalNotAnArtifact) => {
            "`{address}` 不是产物地址；请使用 /artifact <id> 或 /artifact artifact://<id>"
        }
        (L::Es, K::ArtifactRefusalNotAnArtifact) => {
            "`{address}` no es una dirección de artefacto; usa /artifact <id> o /artifact artifact://<id>"
        }

        (L::En, K::ArtifactRefusalNotAnId) => "`{text}` is not an artifact id",
        (L::Ko, K::ArtifactRefusalNotAnId) => "`{text}`은(는) 아티팩트 ID가 아닙니다",
        (L::Jp, K::ArtifactRefusalNotAnId) => "`{text}` はアーティファクト ID ではありません",
        (L::Zh, K::ArtifactRefusalNotAnId) => "`{text}` 不是有效的产物 ID",
        (L::Es, K::ArtifactRefusalNotAnId) => "`{text}` no es un id de artefacto",

        (L::En, K::ArtifactRefusalMissing) => "artifact {id} is not in this session's store",
        (L::Ko, K::ArtifactRefusalMissing) => "아티팩트 {id}번이 이 세션 저장소에 없습니다",
        (L::Jp, K::ArtifactRefusalMissing) => "アーティファクト {id} はこのセッションのストアにありません",
        (L::Zh, K::ArtifactRefusalMissing) => "当前会话存储中没有编号为 {id} 的产物",
        (L::Es, K::ArtifactRefusalMissing) => "el artefacto {id} no está en el almacén de esta sesión",

        (L::En, K::ArtifactRefusalNotAFile) => "artifact {id} is a link or another kind of file; not opened",
        (L::Ko, K::ArtifactRefusalNotAFile) => "아티팩트 {id}번은 링크이거나 일반 파일이 아니어서 열지 않았습니다",
        (L::Jp, K::ArtifactRefusalNotAFile) => {
            "アーティファクト {id} はリンクまたは通常ファイルではないため開きませんでした"
        }
        (L::Zh, K::ArtifactRefusalNotAFile) => "产物 {id} 是符号链接或其他非普通文件，未打开",
        (L::Es, K::ArtifactRefusalNotAFile) => "el artefacto {id} es un enlace u otro tipo de archivo; no se abrió",

        (L::En, K::ArtifactRefusalLinked) => "`{path}` is a link; the artifact store is not followed",
        (L::Ko, K::ArtifactRefusalLinked) => {
            "`{path}`은(는) 링크입니다. 아티팩트 저장소에서는 링크를 따라가지 않습니다"
        }
        (L::Jp, K::ArtifactRefusalLinked) => "`{path}` はリンクのためアーティファクトストアでは辿りません",
        (L::Zh, K::ArtifactRefusalLinked) => "`{path}` 是符号链接；产物存储不会跟随链接",
        (L::Es, K::ArtifactRefusalLinked) => "`{path}` es un enlace; no se sigue en el almacén de artefactos",

        (L::En, K::ArtifactRefusalNotADirectory) => "`{path}` is not a directory",
        (L::Ko, K::ArtifactRefusalNotADirectory) => "`{path}`은(는) 디렉터리가 아닙니다",
        (L::Jp, K::ArtifactRefusalNotADirectory) => "`{path}` はディレクトリではありません",
        (L::Zh, K::ArtifactRefusalNotADirectory) => "`{path}` 不是目录",
        (L::Es, K::ArtifactRefusalNotADirectory) => "`{path}` no es un directorio",

        (L::En, K::ArtifactRefusalStore) => "cannot read the artifact store: {error}",
        (L::Ko, K::ArtifactRefusalStore) => "아티팩트 저장소를 읽을 수 없습니다: {error}",
        (L::Jp, K::ArtifactRefusalStore) => "アーティファクトストアを読み取れません: {error}",
        (L::Zh, K::ArtifactRefusalStore) => "无法读取产物存储: {error}",
        (L::Es, K::ArtifactRefusalStore) => "no se puede leer el almacén de artefactos: {error}",

        // --- Bridge command confirmations (/model, /clear-context, /compact, /archive) ---
        (L::En, K::BridgeModelSet) => "model set to {name}",
        (L::Ko, K::BridgeModelSet) => "모델을 {name}(으)로 설정했습니다",
        (L::Jp, K::BridgeModelSet) => "モデルを {name} に設定しました",
        (L::Zh, K::BridgeModelSet) => "已将模型切换为 {name}",
        (L::Es, K::BridgeModelSet) => "modelo cambiado a {name}",

        (L::En, K::BridgeModelUnlisted) => "The provider does not list this name, so requests may fail.",
        (L::Ko, K::BridgeModelUnlisted) => "제공자의 모델 목록에 없는 이름이라 요청이 실패할 수 있습니다.",
        (L::Jp, K::BridgeModelUnlisted) => {
            "プロバイダーのモデル一覧にない名前のため、リクエストが失敗する可能性があります。"
        }
        (L::Zh, K::BridgeModelUnlisted) => "提供方的模型列表中没有这个名称，请求可能会失败。",
        (L::Es, K::BridgeModelUnlisted) => {
            "El proveedor no incluye este nombre en su lista, así que las solicitudes pueden fallar."
        }

        (L::En, K::BridgeModelClosest) => "The closest one is {name}.",
        (L::Ko, K::BridgeModelClosest) => "가장 비슷한 이름은 {name}입니다.",
        (L::Jp, K::BridgeModelClosest) => "最も近い名前は {name} です。",
        (L::Zh, K::BridgeModelClosest) => "最接近的名称是 {name}。",
        (L::Es, K::BridgeModelClosest) => "El más parecido es {name}.",

        (L::En, K::BridgeContextCleared) => "model context cleared; previous conversation remains in saved history",
        (L::Ko, K::BridgeContextCleared) => "모델 컨텍스트를 비웠습니다. 이전 대화는 저장된 기록에 그대로 남습니다",
        (L::Jp, K::BridgeContextCleared) => "モデルコンテキストを消去しました。以前の会話は履歴に残ります",
        (L::Zh, K::BridgeContextCleared) => "已清空模型上下文；之前的对话仍保留在已保存历史中",
        (L::Es, K::BridgeContextCleared) => {
            "contexto del modelo vaciado; la conversación anterior sigue en el historial guardado"
        }

        (L::En, K::BridgeCompacted) => "model context compacted: summarized {covered} messages",
        (L::Ko, K::BridgeCompacted) => "모델 컨텍스트를 압축했습니다: 메시지 {covered}건을 요약했습니다",
        (L::Jp, K::BridgeCompacted) => "モデルコンテキストを圧縮しました: {covered} 件のメッセージを要約しました",
        (L::Zh, K::BridgeCompacted) => "已压缩模型上下文：摘要了 {covered} 条消息",
        (L::Es, K::BridgeCompacted) => "contexto del modelo compactado: se resumieron {covered} mensajes",

        (L::En, K::BridgeCompactNothing) => "model context unchanged: there is nothing to compact",
        (L::Ko, K::BridgeCompactNothing) => "모델 컨텍스트가 변경되지 않았습니다: 압축할 메시지가 없습니다",
        (L::Jp, K::BridgeCompactNothing) => "モデルコンテキストは変更されていません: 圧縮対象がありません",
        (L::Zh, K::BridgeCompactNothing) => "模型上下文未变化：没有可压缩的内容",
        (L::Es, K::BridgeCompactNothing) => "contexto del modelo sin cambios: no hay nada que compactar",

        (L::En, K::BridgeCompactFailed) => "model context unchanged: compaction failed: {detail}",
        (L::Ko, K::BridgeCompactFailed) => "모델 컨텍스트가 변경되지 않았습니다: 압축 실패: {detail}",
        (L::Jp, K::BridgeCompactFailed) => "モデルコンテキストは変更されていません: 圧縮に失敗しました: {detail}",
        (L::Zh, K::BridgeCompactFailed) => "模型上下文未变化：压缩失败：{detail}",
        (L::Es, K::BridgeCompactFailed) => "contexto del modelo sin cambios: falló la compactación: {detail}",

        (L::En, K::BridgeCompactCancelled) => "model context unchanged: compaction was cancelled",
        (L::Ko, K::BridgeCompactCancelled) => "모델 컨텍스트가 변경되지 않았습니다: 압축이 취소되었습니다",
        (L::Jp, K::BridgeCompactCancelled) => "モデルコンテキストは変更されていません: 圧縮はキャンセルされました",
        (L::Zh, K::BridgeCompactCancelled) => "模型上下文未变化：压缩已取消",
        (L::Es, K::BridgeCompactCancelled) => "contexto del modelo sin cambios: la compactación se canceló",

        (L::En, K::BridgeSessionArchived) => "session archived; open /archived to restore it",
        (L::Ko, K::BridgeSessionArchived) => "세션을 보관했습니다. 복원하려면 /archived를 여세요",
        (L::Jp, K::BridgeSessionArchived) => "セッションをアーカイブしました。復元するには /archived を開いてください",
        (L::Zh, K::BridgeSessionArchived) => "已归档会话；打开 /archived 可恢复",
        (L::Es, K::BridgeSessionArchived) => "sesión archivada; abre /archived para restaurarla",

        (L::En, K::BridgeSessionRestored) => "session restored",
        (L::Ko, K::BridgeSessionRestored) => "세션을 복원했습니다",
        (L::Jp, K::BridgeSessionRestored) => "セッションを復元しました",
        (L::Zh, K::BridgeSessionRestored) => "已恢复会话",
        (L::Es, K::BridgeSessionRestored) => "sesión restaurada",

        // --- /side ---
        (L::En, K::SideAtNeedsArgs) => "side: --at needs a stored message id and a question",
        (L::Ko, K::SideAtNeedsArgs) => "곁가지 질문: --at 뒤에는 저장된 메시지 ID와 질문이 필요합니다",
        (L::Jp, K::SideAtNeedsArgs) => "サイド質問: --at には保存済みメッセージ ID と質問が必要です",
        (L::Zh, K::SideAtNeedsArgs) => "旁路提问: --at 需要指定已保存的消息 ID 和问题",
        (L::Es, K::SideAtNeedsArgs) => "consulta lateral: --at requiere un id de mensaje guardado y una pregunta",

        (L::En, K::SideAskQuestion) => "side: ask a question, for example /side what did we decide about the cache?",
        (L::Ko, K::SideAskQuestion) => "곁가지 질문: 질문을 입력하세요. 예: /side 캐시 정책은 어떻게 정했지?",
        (L::Jp, K::SideAskQuestion) => "サイド質問: 質問を入力してください（例: /side キャッシュ方針はどう決めた？）",
        (L::Zh, K::SideAskQuestion) => "旁路提问: 请输入问题，例如 /side 我们之前对缓存是怎么决定的？",
        (L::Es, K::SideAskQuestion) => {
            "consulta lateral: haz una pregunta, por ejemplo /side ¿qué decidimos sobre la caché?"
        }

        (L::En, K::SideDisconnected) => "side: the harness connection is gone",
        (L::Ko, K::SideDisconnected) => "곁가지 질문: 데몬 연결이 끊겼습니다",
        (L::Jp, K::SideDisconnected) => "サイド質問: ハーネスとの接続が切れています",
        (L::Zh, K::SideDisconnected) => "旁路提问: 与后台服务的连接已断开",
        (L::Es, K::SideDisconnected) => "consulta lateral: se perdió la conexión con el servicio",

        (L::En, K::SideAlreadyOpen) => "side: a side question is already open; esc returns to the conversation",
        (L::Ko, K::SideAlreadyOpen) => "곁가지 질문: 이미 열린 곁가지 질문이 있습니다. esc로 대화로 돌아가세요",
        (L::Jp, K::SideAlreadyOpen) => "サイド質問: すでにサイド質問が開いています。esc で会話に戻れます",
        (L::Zh, K::SideAlreadyOpen) => "旁路提问: 已有旁路提问处于打开状态；按 esc 返回对话",
        (L::Es, K::SideAlreadyOpen) => "consulta lateral: ya hay una consulta abierta; esc vuelve a la conversación",

        (L::En, K::SideNoSession) => "side: no session is attached",
        (L::Ko, K::SideNoSession) => "곁가지 질문: 연결된 세션이 없습니다",
        (L::Jp, K::SideNoSession) => "サイド質問: セッションに接続していません",
        (L::Zh, K::SideNoSession) => "旁路提问: 未连接到会话",
        (L::Es, K::SideNoSession) => "consulta lateral: no hay ninguna sesión conectada",

        // --- /timezone ---
        (L::En, K::TimezoneStatusLine) => "timezone: {value} ({source})",
        (L::Ko, K::TimezoneStatusLine) => "시간대: {value} ({source})",
        (L::Jp, K::TimezoneStatusLine) => "タイムゾーン: {value} ({source})",
        (L::Zh, K::TimezoneStatusLine) => "时区: {value} ({source})",
        (L::Es, K::TimezoneStatusLine) => "zona horaria: {value} ({source})",

        (L::En, K::TimezoneSetLine) => "timezone set to {value} ({source})",
        (L::Ko, K::TimezoneSetLine) => "시간대를 {value}({source})(으)로 설정했습니다",
        (L::Jp, K::TimezoneSetLine) => "タイムゾーンを {value} ({source}) に設定しました",
        (L::Zh, K::TimezoneSetLine) => "已将时区设为 {value} ({source})",
        (L::Es, K::TimezoneSetLine) => "zona horaria cambiada a {value} ({source})",

        (L::En, K::TimezoneSourceDetected) => "device detected",
        (L::Ko, K::TimezoneSourceDetected) => "기기 감지",
        (L::Jp, K::TimezoneSourceDetected) => "端末から検出",
        (L::Zh, K::TimezoneSourceDetected) => "设备检测",
        (L::Es, K::TimezoneSourceDetected) => "detectada del dispositivo",

        (L::En, K::TimezoneSourceUser) => "user configured",
        (L::Ko, K::TimezoneSourceUser) => "직접 지정",
        (L::Jp, K::TimezoneSourceUser) => "ユーザー指定",
        (L::Zh, K::TimezoneSourceUser) => "用户指定",
        (L::Es, K::TimezoneSourceUser) => "configurada por el usuario",

        (L::En, K::TimezoneSessionDisconnected) => "the harness connection is gone; session timezone cannot be changed",
        (L::Ko, K::TimezoneSessionDisconnected) => "데몬 연결이 끊겨 세션 시간대를 변경할 수 없습니다",
        (L::Jp, K::TimezoneSessionDisconnected) => {
            "ハーネス接続が切れているためセッションのタイムゾーンを変更できません"
        }
        (L::Zh, K::TimezoneSessionDisconnected) => "后台连接已断开，无法更改会话时区",
        (L::Es, K::TimezoneSessionDisconnected) => {
            "se perdió la conexión; no se puede cambiar la zona horaria de la sesión"
        }

        (L::En, K::TimezoneUsage) => {
            "Usage: /timezone [status|auto|<IANA-timezone>|session <auto|clear|IANA-timezone>|reset]"
        }
        (L::Ko, K::TimezoneUsage) => {
            "사용법: /timezone [status|auto|<IANA-시간대>|session <auto|clear|IANA-시간대>|reset]"
        }
        (L::Jp, K::TimezoneUsage) => {
            "使い方: /timezone [status|auto|<IANA-タイムゾーン>|session <auto|clear|IANA-タイムゾーン>|reset]"
        }
        (L::Zh, K::TimezoneUsage) => "用法: /timezone [status|auto|<IANA时区>|session <auto|clear|IANA时区>|reset]",
        (L::Es, K::TimezoneUsage) => "Uso: /timezone [status|auto|<zona-IANA>|session <auto|clear|zona-IANA>|reset]",

        (L::En, K::TimezonePickerEmpty) => "no timezones available",
        (L::Ko, K::TimezonePickerEmpty) => "사용할 수 있는 시간대가 없습니다",
        (L::Jp, K::TimezonePickerEmpty) => "利用可能なタイムゾーンがありません",
        (L::Zh, K::TimezonePickerEmpty) => "没有可用的时区",
        (L::Es, K::TimezonePickerEmpty) => "no hay zonas horarias disponibles",

        // --- /session, /rename, /swarm, session changes ---
        (L::En, K::SessionInfoDisconnected) => "the harness connection is gone; there is no session to describe",
        (L::Ko, K::SessionInfoDisconnected) => "데몬 연결이 끊겨 세션 정보를 불러올 수 없습니다",
        (L::Jp, K::SessionInfoDisconnected) => "ハーネス接続が切れているためセッション情報を取得できません",
        (L::Zh, K::SessionInfoDisconnected) => "后台连接已断开，无法获取会话信息",
        (L::Es, K::SessionInfoDisconnected) => "se perdió la conexión; no hay sesión que describir",

        (L::En, K::SessionDeleteNone) => "no session is attached; there is nothing to delete",
        (L::Ko, K::SessionDeleteNone) => "연결된 세션이 없어 삭제할 항목이 없습니다",
        (L::Jp, K::SessionDeleteNone) => "セッションに接続していないため削除対象がありません",
        (L::Zh, K::SessionDeleteNone) => "未连接会话，没有可删除的会话",
        (L::Es, K::SessionDeleteNone) => "no hay ninguna sesión conectada para eliminar",

        (L::En, K::SessionPinUnsupported) => {
            "/session pin: this build stores no OAuth accounts to pin; a session uses its provider profile's key"
        }
        (L::Ko, K::SessionPinUnsupported) => {
            "/session pin: 이 빌드에는 고정할 OAuth 계정이 없습니다. 세션은 제공자 프로필 키를 사용합니다"
        }
        (L::Jp, K::SessionPinUnsupported) => {
            "/session pin: このビルドではピン留めする OAuth アカウントを保持しません。プロバイダ設定のキーを使います"
        }
        (L::Zh, K::SessionPinUnsupported) => {
            "/session pin: 此版本不保存可绑定的 OAuth 账号；会话直接使用提供商配置中的密钥"
        }
        (L::Es, K::SessionPinUnsupported) => {
            "/session pin: esta compilación no guarda cuentas OAuth para fijar; la sesión usa la clave del perfil"
        }

        (L::En, K::SessionUsage) => "usage: /session [info|delete]",
        (L::Ko, K::SessionUsage) => "사용법: /session [info|delete]",
        (L::Jp, K::SessionUsage) => "使い方: /session [info|delete]",
        (L::Zh, K::SessionUsage) => "用法: /session [info|delete]",
        (L::Es, K::SessionUsage) => "uso: /session [info|delete]",

        (L::En, K::CommandTakesNoArgs) => "/{cmd} takes no arguments",
        (L::Ko, K::CommandTakesNoArgs) => "/{cmd} 명령은 인자를 받지 않습니다",
        (L::Jp, K::CommandTakesNoArgs) => "/{cmd} は引数を取りません",
        (L::Zh, K::CommandTakesNoArgs) => "/{cmd} 不接受参数",
        (L::Es, K::CommandTakesNoArgs) => "/{cmd} no admite argumentos",

        (L::En, K::SwarmListDisconnected) => "the harness connection is gone; there are no swarm children to list",
        (L::Ko, K::SwarmListDisconnected) => "데몬 연결이 끊겨 스웜 하위 세션 목록을 가져올 수 없습니다",
        (L::Jp, K::SwarmListDisconnected) => "ハーネス接続が切れているためスウォームの子セッションを取得できません",
        (L::Zh, K::SwarmListDisconnected) => "后台连接已断开，无法列出 swarm 子会话",
        (L::Es, K::SwarmListDisconnected) => "se perdió la conexión; no hay sesiones hijas de swarm para listar",

        (L::En, K::SwarmCmdDisconnected) => "the harness connection is gone; swarm commands cannot run",
        (L::Ko, K::SwarmCmdDisconnected) => "데몬 연결이 끊겨 스웜 명령을 실행할 수 없습니다",
        (L::Jp, K::SwarmCmdDisconnected) => "ハーネス接続が切れているためスウォームコマンドを実行できません",
        (L::Zh, K::SwarmCmdDisconnected) => "后台连接已断开，无法运行 swarm 命令",
        (L::Es, K::SwarmCmdDisconnected) => "se perdió la conexión; no se pueden ejecutar comandos swarm",

        (L::En, K::RenameInvalidTitle) => "enter a title without control characters: /rename <title>",
        (L::Ko, K::RenameInvalidTitle) => "제어 문자가 없는 제목을 입력하세요: /rename <제목>",
        (L::Jp, K::RenameInvalidTitle) => "制御文字を含まないタイトルを入力してください: /rename <タイトル>",
        (L::Zh, K::RenameInvalidTitle) => "请输入不含控制字符的标题: /rename <标题>",
        (L::Es, K::RenameInvalidTitle) => "introduce un título sin caracteres de control: /rename <título>",

        (L::En, K::SessionChangeTurnRunning) => "the turn is still running; /{name} works once it ends",
        (L::Ko, K::SessionChangeTurnRunning) => "턴이 아직 실행 중입니다. 끝난 뒤 /{name}을(를) 사용할 수 있습니다",
        (L::Jp, K::SessionChangeTurnRunning) => "ターン実行中です。終了後に /{name} を実行できます",
        (L::Zh, K::SessionChangeTurnRunning) => "当前轮次仍在运行；结束后才能使用 /{name}",
        (L::Es, K::SessionChangeTurnRunning) => "el turno sigue en curso; /{name} funcionará cuando termine",

        (L::En, K::SessionChangeHeldPending) => {
            "a held model or effort change is still being applied; /{name} works in a moment"
        }
        (L::Ko, K::SessionChangeHeldPending) => {
            "대기 중인 모델 또는 추론 강도 변경을 적용하고 있습니다. 잠시 후 /{name}을(를) 다시 시도하세요"
        }
        (L::Jp, K::SessionChangeHeldPending) => {
            "保留中のモデルまたは推論レベル変更を適用しています。少し待ってから /{name} を実行してください"
        }
        (L::Zh, K::SessionChangeHeldPending) => "正在应用挂起的模型或推理强度更改；请稍后再执行 /{name}",
        (L::Es, K::SessionChangeHeldPending) => {
            "se está aplicando un cambio pendiente de modelo o esfuerzo; /{name} funcionará enseguida"
        }

        (L::En, K::SessionChangeDisconnected) => "the harness connection is gone; there is no session to change to",
        (L::Ko, K::SessionChangeDisconnected) => "데몬 연결이 끊겨 세션을 변경할 수 없습니다",
        (L::Jp, K::SessionChangeDisconnected) => "ハーネス接続が切れているためセッションを切り替えられません",
        (L::Zh, K::SessionChangeDisconnected) => "后台连接已断开，无法切换会话",
        (L::Es, K::SessionChangeDisconnected) => "se perdió la conexión; no hay sesión a la que cambiar",

        // --- /record & /replay ---
        (L::En, K::RecordStarted) => {
            "recording to {path}; approval answers, unsent drafts and tool bodies stay out; /record stop ends it"
        }
        (L::Ko, K::RecordStarted) => {
            "{path}에 녹화를 시작했습니다. 승인 응답·미전송 초안·도구 본문은 제외되며 /record stop으로 종료합니다"
        }
        (L::Jp, K::RecordStarted) => {
            "{path} へ記録を開始しました（承認回答・未送信下書き・ツール本文は除外）。/record stop で終了します"
        }
        (L::Zh, K::RecordStarted) => {
            "正在录制到 {path}（不包含审批回复、未发送草稿和工具正文）；运行 /record stop 结束"
        }
        (L::Es, K::RecordStarted) => {
            "grabando en {path}; se omiten respuestas de aprobación, borradores y cuerpos de herramientas; /record stop detiene"
        }

        (L::En, K::RecordStatusLine) => "recording to {path} ({events} events)",
        (L::Ko, K::RecordStatusLine) => "{path}에 녹화 중 (이벤트 {events}건)",
        (L::Jp, K::RecordStatusLine) => "{path} へ記録中 ({events} イベント)",
        (L::Zh, K::RecordStatusLine) => "正在录制到 {path} ({events} 条事件)",
        (L::Es, K::RecordStatusLine) => "grabando en {path} ({events} eventos)",

        (L::En, K::RecordStopped) => "recording stopped at {path} ({events} events): {error}",
        (L::Ko, K::RecordStopped) => "{path} 녹화가 중단되었습니다 (이벤트 {events}건): {error}",
        (L::Jp, K::RecordStopped) => "{path} の記録が停止しました ({events} イベント): {error}",
        (L::Zh, K::RecordStopped) => "录制在 {path} 停止 ({events} 条事件): {error}",
        (L::Es, K::RecordStopped) => "la grabación se detuvo en {path} ({events} eventos): {error}",

        (L::En, K::ReplayNoRecordings) => "no recordings under {dir}",
        (L::Ko, K::ReplayNoRecordings) => "{dir}에 녹화 파일이 없습니다",
        (L::Jp, K::ReplayNoRecordings) => "{dir} に記録ファイルがありません",
        (L::Zh, K::ReplayNoRecordings) => "{dir} 下没有录制文件",
        (L::Es, K::ReplayNoRecordings) => "no hay grabaciones en {dir}",

        (L::En, K::ReplayEmptyFile) => "replay: {path} holds no events",
        (L::Ko, K::ReplayEmptyFile) => "재생: {path}에 이벤트가 없습니다",
        (L::Jp, K::ReplayEmptyFile) => "再生: {path} にイベントが含まれていません",
        (L::Zh, K::ReplayEmptyFile) => "回放: {path} 中没有事件",
        (L::Es, K::ReplayEmptyFile) => "reproducción: {path} no contiene eventos",

        (L::En, K::ReplayHeader) => {
            "replaying {name}: {events} events over {duration}; space pauses, left/right seek 5s, +/- speed, esc stops"
        }
        (L::Ko, K::ReplayHeader) => {
            "{name} 재생 중: 이벤트 {events}건 ({duration}). space 일시정지, ←/→ 5초 이동, +/- 배속, esc 종료"
        }
        (L::Jp, K::ReplayHeader) => {
            "{name} を再生中: {events} イベント ({duration})。space 一時停止、←/→ 5秒移動、+/- 速度、esc 終了"
        }
        (L::Zh, K::ReplayHeader) => {
            "正在回放 {name}：{events} 条事件 ({duration})；space 暂停，←/→ 快进退 5 秒，+/- 调速，esc 停止"
        }
        (L::Es, K::ReplayHeader) => {
            "reproduciendo {name}: {events} eventos en {duration}; space pausa, ←/→ 5s, +/- velocidad, esc detiene"
        }

        (L::En, K::ReplayEnded) => {
            "replay ended at {pos} of {dur} ({played}/{total} events); press esc or q to return to the conversation"
        }
        (L::Ko, K::ReplayEnded) => {
            "재생이 끝났습니다: {pos} / {dur} ({played}/{total}건). esc 또는 q로 대화로 돌아갑니다"
        }
        (L::Jp, K::ReplayEnded) => "再生終了: {pos} / {dur} ({played}/{total} イベント)。esc または q で会話に戻ります",
        (L::Zh, K::ReplayEnded) => "回放结束：{pos} / {dur} ({played}/{total} 条事件)；按 esc 或 q 返回对话",
        (L::Es, K::ReplayEnded) => {
            "reproducción finalizada en {pos} de {dur} ({played}/{total} eventos); pulsa esc o q para volver a la conversación"
        }

        (L::En, K::ReplayStateLine) => "replay {state} at {pos} of {dur} ({played}/{total} events)",
        (L::Ko, K::ReplayStateLine) => "재생 {state}: {pos} / {dur} ({played}/{total}건)",
        (L::Jp, K::ReplayStateLine) => "再生{state}: {pos} / {dur} ({played}/{total} イベント)",
        (L::Zh, K::ReplayStateLine) => "回放已{state}：{pos} / {dur} ({played}/{total} 条事件)",
        (L::Es, K::ReplayStateLine) => "reproducción {state} en {pos} de {dur} ({played}/{total} eventos)",

        (L::En, K::ReplayWordPaused) => "paused",
        (L::Ko, K::ReplayWordPaused) => "일시정지",
        (L::Jp, K::ReplayWordPaused) => "一時停止",
        (L::Zh, K::ReplayWordPaused) => "暂停",
        (L::Es, K::ReplayWordPaused) => "en pausa",

        (L::En, K::ReplayWordResumed) => "resumed",
        (L::Ko, K::ReplayWordResumed) => "재개",
        (L::Jp, K::ReplayWordResumed) => "再開",
        (L::Zh, K::ReplayWordResumed) => "继续",
        (L::Es, K::ReplayWordResumed) => "reanudada",

        (L::En, K::ReplayWordStopped) => "stopped",
        (L::Ko, K::ReplayWordStopped) => "중지",
        (L::Jp, K::ReplayWordStopped) => "停止",
        (L::Zh, K::ReplayWordStopped) => "停止",
        (L::Es, K::ReplayWordStopped) => "detenida",

        (L::En, K::ReplaySeekedLine) => "replay seeked to {pos} of {dur} ({played}/{total} events)",
        (L::Ko, K::ReplaySeekedLine) => "재생 위치 이동: {pos} / {dur} ({played}/{total}건)",
        (L::Jp, K::ReplaySeekedLine) => "再生位置を移動: {pos} / {dur} ({played}/{total} イベント)",
        (L::Zh, K::ReplaySeekedLine) => "回放跳转至：{pos} / {dur} ({played}/{total} 条事件)",
        (L::Es, K::ReplaySeekedLine) => "reproducción movida a {pos} de {dur} ({played}/{total} eventos)",

        (L::En, K::ReplaySpeedLine) => "replay speed {speed}x",
        (L::Ko, K::ReplaySpeedLine) => "재생 배속 {speed}x",
        (L::Jp, K::ReplaySpeedLine) => "再生速度 {speed}x",
        (L::Zh, K::ReplaySpeedLine) => "回放速度 {speed}x",
        (L::Es, K::ReplaySpeedLine) => "velocidad de reproducción {speed}x",

        // --- --hide-thinking startup notice ---
        (L::En, K::HideThinkingNotice) => "reasoning hidden by --hide-thinking; {shows}",
        (L::Ko, K::HideThinkingNotice) => "--hide-thinking 옵션으로 추론을 숨겼습니다. {shows}",
        (L::Jp, K::HideThinkingNotice) => "--hide-thinking により推論を非表示にしました。{shows}",
        (L::Zh, K::HideThinkingNotice) => "已按 --hide-thinking 隐藏推理过程；{shows}",
        (L::Es, K::HideThinkingNotice) => "razonamiento oculto por --hide-thinking; {shows}",

        (L::En, K::HideThinkingKeyShows) => "{key} shows it for this session",
        (L::Ko, K::HideThinkingKeyShows) => "이 세션에서 보려면 {key} 키를 누르세요",
        (L::Jp, K::HideThinkingKeyShows) => "このセッションで表示するには {key} を押してください",
        (L::Zh, K::HideThinkingKeyShows) => "按 {key} 可在当前会话中显示",
        (L::Es, K::HideThinkingKeyShows) => "{key} lo muestra en esta sesión",

        (L::En, K::HideThinkingUnbound) => "no key is bound to show it; /help lists the keys in force",
        (L::Ko, K::HideThinkingUnbound) => "표시 단축키가 지정되어 있지 않습니다. /help에서 현재 단축키를 확인하세요",
        (L::Jp, K::HideThinkingUnbound) => "表示キーが未割り当てです。/help で現在のキー一覧を確認できます",
        (L::Zh, K::HideThinkingUnbound) => "未绑定显示快捷键；/help 可查看当前快捷键",
        (L::Es, K::HideThinkingUnbound) => "no hay tecla asignada para mostrarlo; /help lista las teclas activas",

        // --- /mcp, image-in-command, thinking toggle, /retry, cancel ---
        (L::En, K::McpDisconnected) => "the harness connection is gone; MCP servers cannot be inspected",
        (L::Ko, K::McpDisconnected) => "하네스 연결이 끊어져 MCP 서버를 조회할 수 없습니다",
        (L::Jp, K::McpDisconnected) => "ハーネス接続が切れているため、MCP サーバーを確認できません",
        (L::Zh, K::McpDisconnected) => "与运行时的连接已断开，无法检查 MCP 服务器",
        (L::Es, K::McpDisconnected) => {
            "se perdió la conexión con el entorno; no se pueden inspeccionar los servidores MCP"
        }

        (L::En, K::ImageInCommand) => {
            "an attached image is sent with a message, not with a command; take it out of the command line"
        }
        (L::Ko, K::ImageInCommand) => "첨부 이미지는 명령이 아니라 메시지와 함께 보냅니다. 명령줄에서 이미지를 빼세요",
        (L::Jp, K::ImageInCommand) => {
            "添付画像はコマンドではなくメッセージと一緒に送信します。コマンド行から外してください"
        }
        (L::Zh, K::ImageInCommand) => "附加的图片应随消息发送，而不是随命令发送；请先从命令行中移除",
        (L::Es, K::ImageInCommand) => {
            "una imagen adjunta se envía con un mensaje, no con un comando; quítala de la línea del comando"
        }

        (L::En, K::ThinkingShown) => {
            "reasoning shown for this session: it is kept from the next delta, the deltas dropped meanwhile stay gone, and the reasoning effort is unchanged"
        }
        (L::Ko, K::ThinkingShown) => {
            "이 세션에서 추론을 표시합니다: 다음 델타부터 표시되며 그동안 버려진 내용은 복구되지 않고, 추론 강도는 그대로 유지됩니다"
        }
        (L::Jp, K::ThinkingShown) => {
            "このセッションで推論を表示します。次のデルタから保持され、非表示中に破棄された分は戻りません。推論レベルは変わりません"
        }
        (L::Zh, K::ThinkingShown) => {
            "已为当前会话显示推理过程：从下一个增量开始保留，此前丢弃的增量不会恢复，推理强度保持不变"
        }
        (L::Es, K::ThinkingShown) => {
            "razonamiento visible en esta sesión: se conserva desde el siguiente delta, lo descartado no vuelve y el esfuerzo no cambia"
        }

        (L::En, K::ThinkingHidden) => {
            "reasoning hidden for this session: later deltas are dropped, the reasoning already committed stays on screen, and the reasoning effort is unchanged"
        }
        (L::Ko, K::ThinkingHidden) => {
            "이 세션에서 추론을 숨깁니다: 이후 델타는 버려지고 이미 기록된 추론은 화면에 남으며, 추론 강도는 그대로 유지됩니다"
        }
        (L::Jp, K::ThinkingHidden) => {
            "このセッションで推論を非表示にします。以降のデルタは破棄され、表示済みの推論はそのまま残ります。推論レベルは変わりません"
        }
        (L::Zh, K::ThinkingHidden) => {
            "已为当前会话隐藏推理过程：后续增量将被丢弃，已提交的推理仍保留在屏幕上，推理强度保持不变"
        }
        (L::Es, K::ThinkingHidden) => {
            "razonamiento oculto en esta sesión: los siguientes deltas se descartan, lo ya mostrado permanece y el esfuerzo no cambia"
        }

        (L::En, K::RetryDisconnected) => "retry: the connection to the harness is gone, so no turn can be continued",
        (L::Ko, K::RetryDisconnected) => "재시도: 하네스 연결이 끊어져 턴을 이어서 실행할 수 없습니다",
        (L::Jp, K::RetryDisconnected) => "再試行: ハーネス接続が切れているためターンを続行できません",
        (L::Zh, K::RetryDisconnected) => "重试：与运行时的连接已断开，无法继续该轮次",
        (L::Es, K::RetryDisconnected) => {
            "reintentar: se perdió la conexión con el entorno, no se puede continuar el turno"
        }

        (L::En, K::RetryTurnRunning) => "retry: a turn is running, so there is no failed turn to continue",
        (L::Ko, K::RetryTurnRunning) => "재시도: 현재 턴이 실행 중이어서 이어서 실행할 실패한 턴이 없습니다",
        (L::Jp, K::RetryTurnRunning) => "再試行: ターンを実行中のため、続行できる失敗ターンがありません",
        (L::Zh, K::RetryTurnRunning) => "重试：当前有轮次正在运行，没有可继续的失败轮次",
        (L::Es, K::RetryTurnRunning) => "reintentar: hay un turno en curso, no hay un turno fallido que continuar",

        (L::En, K::RetryContinuing) => "continuing the failed turn",
        (L::Ko, K::RetryContinuing) => "실패한 턴을 이어서 실행합니다",
        (L::Jp, K::RetryContinuing) => "失敗したターンを続行します",
        (L::Zh, K::RetryContinuing) => "正在继续失败的轮次",
        (L::Es, K::RetryContinuing) => "continuando el turno fallido",

        (L::En, K::TurnInterrupted) => "The turn was interrupted by a cancellation request.",
        (L::Ko, K::TurnInterrupted) => "취소 요청으로 턴이 중단되었습니다.",
        (L::Jp, K::TurnInterrupted) => "キャンセル要求によりターンが中断されました。",
        (L::Zh, K::TurnInterrupted) => "该轮次因取消请求而中断。",
        (L::Es, K::TurnInterrupted) => "El turno se interrumpió por una solicitud de cancelación.",

        // --- /voice ---
        (L::En, K::VoiceUsage) => crate::voice::USAGE,
        (L::Ko, K::VoiceUsage) => {
            "음성: /voice로 받아쓰기를 시작하거나 끝냅니다. consent, forget, stop, cancel, say <문장>, read, status도 지원합니다"
        }
        (L::Jp, K::VoiceUsage) => {
            "音声: /voice で音声入力を開始・終了します。consent, forget, stop, cancel, say <文>, read, status も使えます"
        }
        (L::Zh, K::VoiceUsage) => {
            "语音：/voice 开始或结束听写；还支持 consent、forget、stop、cancel、say <文本>、read、status"
        }
        (L::Es, K::VoiceUsage) => {
            "voz: /voice inicia o termina el dictado; también consent, forget, stop, cancel, say <texto>, read, status"
        }

        (L::En, K::VoiceConsentPrompt) => crate::voice::CONSENT,
        (L::Ko, K::VoiceConsentPrompt) => {
            "음성: 로컬 음성은 이 기기의 마이크와 설치된 프로그램을 사용합니다. 오디오와 인식된 텍스트는 이 기기 밖(하네스·모델·네트워크)으로 전송되지 않으며, 시스템이 마이크 권한을 물을 수 있습니다. 거부해도 텍스트 입력은 그대로 유지됩니다. 이 세션에서 허용하려면 /voice consent를 입력하세요."
        }
        (L::Jp, K::VoiceConsentPrompt) => {
            "音声: ローカル音声はこの端末のマイクとインストール済みプログラムを使います。音声と認識テキストは端末外へ送信されません。マイク権限を拒否してもテキスト入力は維持されます。このセッションで許可するには /voice consent と入力してください。"
        }
        (L::Zh, K::VoiceConsentPrompt) => {
            "语音：本地语音仅使用本机麦克风和已安装程序，音频与识别文本不会离开本机。拒绝麦克风权限不会影响文本输入。输入 /voice consent 以在当前会话允许录音。"
        }
        (L::Es, K::VoiceConsentPrompt) => {
            "voz: la voz local usa el micrófono y programas de este equipo; ni el audio ni el texto salen del dispositivo. Escribe /voice consent para permitir la captura en esta sesión."
        }

        (L::En, K::VoiceConsentRecorded) => {
            "voice: consent recorded for this session; switching sessions, losing the connection or leaving forgets it, and nothing leaves this device"
        }
        (L::Ko, K::VoiceConsentRecorded) => {
            "음성: 이 세션의 동의를 기록했습니다. 세션을 전환하거나 연결이 끊기거나 종료하면 해제되며, 어떤 데이터도 기기 밖으로 나가지 않습니다"
        }
        (L::Jp, K::VoiceConsentRecorded) => {
            "音声: このセッションの同意を記録しました。セッション切替・切断・終了で解除され、データは端末外へ送信されません"
        }
        (L::Zh, K::VoiceConsentRecorded) => {
            "语音：已记录当前会话的同意；切换会话、断开连接或退出时会自动撤销，数据不会离开本机"
        }
        (L::Es, K::VoiceConsentRecorded) => {
            "voz: consentimiento registrado para esta sesión; al cambiar de sesión, desconectarse o salir se olvida y nada sale del dispositivo"
        }

        (L::En, K::VoiceConsentForgotten) => {
            "voice: consent forgotten; any capture, recognition or playback was stopped"
        }
        (L::Ko, K::VoiceConsentForgotten) => {
            "음성: 동의를 철회했습니다. 진행 중이던 녹음·인식·재생을 모두 중지했습니다"
        }
        (L::Jp, K::VoiceConsentForgotten) => "音声: 同意を取り消しました。録音・認識・再生をすべて停止しました",
        (L::Zh, K::VoiceConsentForgotten) => "语音：已撤销同意；正在进行的录音、识别或播放已停止",
        (L::Es, K::VoiceConsentForgotten) => {
            "voz: consentimiento revocado; se detuvo cualquier captura, reconocimiento o reproducción"
        }

        (L::En, K::VoiceCancelled) => "voice: cancelled; the draft is unchanged",
        (L::Ko, K::VoiceCancelled) => "음성: 취소했습니다. 작성 중인 입력은 그대로입니다",
        (L::Jp, K::VoiceCancelled) => "音声: キャンセルしました。下書きは変更されていません",
        (L::Zh, K::VoiceCancelled) => "语音：已取消；草稿保持不变",
        (L::Es, K::VoiceCancelled) => "voz: cancelado; el borrador no cambió",

        (L::En, K::VoicePlaybackStopped) => "voice: playback stopped",
        (L::Ko, K::VoicePlaybackStopped) => "음성: 재생을 중지했습니다",
        (L::Jp, K::VoicePlaybackStopped) => "音声: 再生を停止しました",
        (L::Zh, K::VoicePlaybackStopped) => "语音：已停止播放",
        (L::Es, K::VoicePlaybackStopped) => "voz: reproducción detenida",

        (L::En, K::VoiceNothingRunning) => "voice: nothing is running",
        (L::Ko, K::VoiceNothingRunning) => "음성: 실행 중인 작업이 없습니다",
        (L::Jp, K::VoiceNothingRunning) => "音声: 実行中の処理はありません",
        (L::Zh, K::VoiceNothingRunning) => "语音：当前没有运行中的任务",
        (L::Es, K::VoiceNothingRunning) => "voz: no hay nada en ejecución",

        (L::En, K::VoiceRecognizing) => "voice: recognizing on this device; the draft is not sent",
        (L::Ko, K::VoiceRecognizing) => "음성: 이 기기에서 음성을 인식 중입니다. 입력은 자동 전송되지 않습니다",
        (L::Jp, K::VoiceRecognizing) => "音声: この端末で認識しています。下書きは自動送信されません",
        (L::Zh, K::VoiceRecognizing) => "语音：正在本机识别；草稿不会自动发送",
        (L::Es, K::VoiceRecognizing) => "voz: reconociendo en este dispositivo; el borrador no se envía",

        (L::En, K::VoiceSayNeedsText) => "voice: /voice say needs the text to speak",
        (L::Ko, K::VoiceSayNeedsText) => "음성: /voice say 뒤에 읽을 텍스트를 입력하세요",
        (L::Jp, K::VoiceSayNeedsText) => "音声: /voice say には読み上げるテキストが必要です",
        (L::Zh, K::VoiceSayNeedsText) => "语音：/voice say 需要提供要朗读的文本",
        (L::Es, K::VoiceSayNeedsText) => "voz: /voice say necesita el texto a leer",

        (L::En, K::VoiceSpeakingLocally) => "voice: speaking locally; /voice stop or esc stops it",
        (L::Ko, K::VoiceSpeakingLocally) => "음성: 로컬에서 읽는 중입니다. /voice stop 또는 esc로 중지합니다",
        (L::Jp, K::VoiceSpeakingLocally) => "音声: ローカルで読み上げ中です。/voice stop または esc で停止します",
        (L::Zh, K::VoiceSpeakingLocally) => "语音：正在本地朗读；运行 /voice stop 或按 esc 停止",
        (L::Es, K::VoiceSpeakingLocally) => "voz: leyendo localmente; /voice stop o esc lo detiene",

        (L::En, K::VoiceNoAnswerToRead) => "voice: there is no answer to read yet",
        (L::Ko, K::VoiceNoAnswerToRead) => "음성: 읽을 응답이 아직 없습니다",
        (L::Jp, K::VoiceNoAnswerToRead) => "音声: 読み上げる回答がまだありません",
        (L::Zh, K::VoiceNoAnswerToRead) => "语音：还没有可朗读的回复",
        (L::Es, K::VoiceNoAnswerToRead) => "voz: todavía no hay ninguna respuesta para leer",

        (L::En, K::VoiceNoSpeechRecognized) => "voice: no speech was recognized",
        (L::Ko, K::VoiceNoSpeechRecognized) => "음성: 인식된 음성이 없습니다",
        (L::Jp, K::VoiceNoSpeechRecognized) => "音声: 音声を認識できませんでした",
        (L::Zh, K::VoiceNoSpeechRecognized) => "语音：未识别到语音",
        (L::Es, K::VoiceNoSpeechRecognized) => "voz: no se reconoció voz",

        // --- /live ---
        (L::En, K::LiveUsage) => crate::voice::live::USAGE,
        (L::Ko, K::LiveUsage) => {
            "실시간 음성: /live로 실시간 음성 모드/입력을 전환합니다. consent, forget, start, talk, end, stop, reconnect, leave, status도 지원합니다"
        }
        (L::Jp, K::LiveUsage) => {
            "ライブ音声: /live でライブ音声モード・入力を切り替えます。consent, forget, start, talk, end, stop, reconnect, leave, status も使えます"
        }
        (L::Zh, K::LiveUsage) => {
            "实时语音：/live 切换实时语音模式/采集；还支持 consent、forget、start、talk、end、stop、reconnect、leave、status"
        }
        (L::Es, K::LiveUsage) => {
            "voz en vivo: /live alterna el modo/captura de audio; también consent, forget, start, talk, end, stop, reconnect, leave, status"
        }

        (L::En, K::LiveConsentPrompt) => crate::voice::live::CONSENT,
        (L::Ko, K::LiveConsentPrompt) => {
            "실시간 음성: 설정된 외부 어댑터/엔드포인트(`voice.live_command`, `voice.live_endpoint`)로 음성을 스트리밍합니다. 기본값은 꺼짐이며 사전 설정된 외부 엔드포인트는 없습니다. 이 세션에서 허용하려면 /live consent를 입력하세요."
        }
        (L::Jp, K::LiveConsentPrompt) => {
            "ライブ音声: 設定された外部アダプタ/エンドポイント（`voice.live_command`, `voice.live_endpoint`）へ音声を送信します。既定ではオフです。このセッションで許可するには /live consent と入力してください。"
        }
        (L::Zh, K::LiveConsentPrompt) => {
            "实时语音：将语音流式传输到你配置的外部适配器/端点（`voice.live_command`、`voice.live_endpoint`）。默认关闭且无预设第三方端点。输入 /live consent 以在当前会话允许。"
        }
        (L::Es, K::LiveConsentPrompt) => {
            "voz en vivo: transmite audio a tu adaptador o endpoint configurado (`voice.live_command`, `voice.live_endpoint`). Está desactivada por defecto. Escribe /live consent para permitirla en esta sesión."
        }

        (L::En, K::LiveConsentRecorded) => {
            "live voice: consent recorded for this session; switching sessions, disconnecting or leaving forgets it"
        }
        (L::Ko, K::LiveConsentRecorded) => {
            "실시간 음성: 이 세션의 동의를 기록했습니다. 세션 전환·연결 끊김·종료 시 자동으로 해제됩니다"
        }
        (L::Jp, K::LiveConsentRecorded) => {
            "ライブ音声: このセッションの同意を記録しました。セッション切替・切断・終了で自動的に解除されます"
        }
        (L::Zh, K::LiveConsentRecorded) => "实时语音：已记录当前会话的同意；切换会话、断线或退出时会自动撤销",
        (L::Es, K::LiveConsentRecorded) => {
            "voz en vivo: consentimiento registrado para esta sesión; al cambiar de sesión, desconectarse o salir se olvida"
        }

        (L::En, K::LiveConsentForgotten) => {
            "live voice: consent forgotten and audio session stopped; text session active"
        }
        (L::Ko, K::LiveConsentForgotten) => {
            "실시간 음성: 동의를 철회하고 오디오 세션을 중지했습니다. 텍스트 세션은 계속 활성 상태입니다"
        }
        (L::Jp, K::LiveConsentForgotten) => {
            "ライブ音声: 同意を取り消し、音声セッションを停止しました。テキストセッションは継続中です"
        }
        (L::Zh, K::LiveConsentForgotten) => "实时语音：已撤销同意并停止音频会话；文本会话保持活跃",
        (L::Es, K::LiveConsentForgotten) => {
            "voz en vivo: consentimiento revocado y sesión de audio detenida; la sesión de texto sigue activa"
        }

        (L::En, K::LiveStopped) => "live voice: stopped; unsubmitted captures retired and text session active",
        (L::Ko, K::LiveStopped) => {
            "실시간 음성: 중지했습니다. 미전송 녹음을 폐기했으며 텍스트 세션은 계속 활성 상태입니다"
        }
        (L::Jp, K::LiveStopped) => "ライブ音声: 停止しました。未送信の録音を破棄し、テキストセッションは継続中です",
        (L::Zh, K::LiveStopped) => "实时语音：已停止；未提交的采集已作废，文本会话保持活跃",
        (L::Es, K::LiveStopped) => {
            "voz en vivo: detenida; las capturas sin enviar se descartaron y la sesión de texto sigue activa"
        }

        (L::En, K::LiveLeft) => "live voice: left audio mode; consent forgotten and text session remains active",
        (L::Ko, K::LiveLeft) => {
            "실시간 음성: 오디오 모드를 종료했습니다. 동의를 해제했으며 텍스트 세션은 그대로 유지됩니다"
        }
        (L::Jp, K::LiveLeft) => "ライブ音声: 音声モードを終了しました。同意を解除し、テキストセッションは維持されます",
        (L::Zh, K::LiveLeft) => "实时语音：已退出音频模式；同意已撤销，文本会话保持活跃",
        (L::Es, K::LiveLeft) => {
            "voz en vivo: saliste del modo de audio; el consentimiento se olvidó y la sesión de texto sigue activa"
        }

        (L::En, K::LiveConnecting) => "live voice: connecting adapter; /live leave returns to text mode anytime",
        (L::Ko, K::LiveConnecting) => {
            "실시간 음성: 어댑터에 연결 중입니다. 언제든 /live leave로 텍스트 모드로 돌아갈 수 있습니다"
        }
        (L::Jp, K::LiveConnecting) => {
            "ライブ音声: アダプタに接続中です。いつでも /live leave でテキストモードに戻れます"
        }
        (L::Zh, K::LiveConnecting) => "实时语音：正在连接适配器；随时可运行 /live leave 返回文本模式",
        (L::Es, K::LiveConnecting) => {
            "voz en vivo: conectando adaptador; /live leave vuelve al modo texto en cualquier momento"
        }

        (L::En, K::LiveCapturing) => "live voice: capturing audio; /live end sends it, esc cancels without sending",
        (L::Ko, K::LiveCapturing) => {
            "실시간 음성: 오디오를 수집 중입니다. /live end로 전송하고 esc로 전송 없이 취소합니다"
        }
        (L::Jp, K::LiveCapturing) => "ライブ音声: 音声を収集中です。/live end で送信、esc で送信せずにキャンセルします",
        (L::Zh, K::LiveCapturing) => "实时语音：正在采集音频；运行 /live end 发送，按 esc 取消而不发送",
        (L::Es, K::LiveCapturing) => "voz en vivo: capturando audio; /live end la envía y esc cancela sin enviar",

        (L::En, K::LiveCaptureFinishing) => "live voice: finishing capture; returning to ready",
        (L::Ko, K::LiveCaptureFinishing) => "실시간 음성: 수집을 마무리하고 대기 상태로 돌아갑니다",
        (L::Jp, K::LiveCaptureFinishing) => "ライブ音声: 収集を終了し、待機状態に戻ります",
        (L::Zh, K::LiveCaptureFinishing) => "实时语音：正在结束采集，返回就绪状态",
        (L::Es, K::LiveCaptureFinishing) => "voz en vivo: finalizando captura; volviendo a listo",

        (L::En, K::LiveCaptureDiscarded) => "live voice: capture discarded; text session active",
        (L::Ko, K::LiveCaptureDiscarded) => "실시간 음성: 수집을 폐기했습니다. 텍스트 세션은 활성 상태입니다",
        (L::Jp, K::LiveCaptureDiscarded) => "ライブ音声: 収集を破棄しました。テキストセッションは継続中です",
        (L::Zh, K::LiveCaptureDiscarded) => "实时语音：已丢弃采集；文本会话保持活跃",
        (L::Es, K::LiveCaptureDiscarded) => "voz en vivo: captura descartada; la sesión de texto sigue activa",

        (L::En, K::LiveCaptureCancelled) => "live voice: capture cancelled; draft and text session unchanged",
        (L::Ko, K::LiveCaptureCancelled) => {
            "실시간 음성: 수집을 취소했습니다. 작성 중인 입력과 텍스트 세션은 그대로입니다"
        }
        (L::Jp, K::LiveCaptureCancelled) => {
            "ライブ音声: 収集をキャンセルしました。下書きとテキストセッションはそのままです"
        }
        (L::Zh, K::LiveCaptureCancelled) => "实时语音：已取消采集；草稿和文本会话保持不变",
        (L::Es, K::LiveCaptureCancelled) => {
            "voz en vivo: captura cancelada; el borrador y la sesión de texto no cambiaron"
        }
    };
    Some(text)
}
