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
    };
    Some(text)
}
