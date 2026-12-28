//! Five-language (`en`, `ko`, `jp`, `zh`, `es`) catalog for `/stats`, `/jobs`,
//! `/fork`, `/resume`, `/archive`, `/links`, `/todo`, `/queue`, `/language`,
//! model cycling, and plan-mode action notices and warnings.
//!
//! `Language::En` preserves the exact existing English wording byte for byte.

use horon_agent_sdk::UsageReport;
use horon_agent_tool_types::Language;

/// One localizable action notice, warning, refusal, or report label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActionKey {
    StatsHeader,
    StatsInput,
    StatsOutput,
    StatsCacheRead,
    StatsCacheWrite,
    StatsRequests,
    StatsEstimatedCost,
    StatsUnknown,
    JobsCancelling,
    JobsCancelFailed,
    JobsRefreshFailed,
    JobsNotTerminal,
    JobsRefusalUnknown,
    JobsRefusalFinal,
    JobsRefusalNotCancellable,
    JobsRefusalDefault,
    JobsNoOutputYet,
    ForkNoSession,
    AttachingTo,
    ForkingBefore,
    LinksPreviewOpen,
    LinksOpening,
    ModelDisconnected,
    ModelShortlistEmpty,
    ArchiveLeaveCurrent,
    TodoNotAttached,
    TodoStatusUpdated,
    TodoRefusalStale,
    TodoRefusalUnknown,
    TodoRefusalInvalidStatus,
    TodoRefusalInvalidBlocker,
    TodoRefusalDefault,
    TodoMissingId,
    QueueDisconnected,
    QueueStoppingToDeliver,
    QueueEmpty,
    PlanDisconnected,
    ReplyLanguageDisconnected,
}

/// Look up `key` in `lang`; returns `None` when not translated so callers fall
/// back to English.
pub fn lookup(lang: Language, key: ActionKey) -> Option<&'static str> {
    use ActionKey as K;
    use Language as L;
    let text = match (lang, key) {
        // --- /stats ---
        (L::En, K::StatsHeader) => "Session token usage",
        (L::Ko, K::StatsHeader) => "세션 토큰 사용량",
        (L::Jp, K::StatsHeader) => "セッションのトークン使用量",
        (L::Zh, K::StatsHeader) => "会话 Token 用量",
        (L::Es, K::StatsHeader) => "Uso de tokens de la sesión",

        (L::En, K::StatsInput) => "Input",
        (L::Ko, K::StatsInput) => "입력",
        (L::Jp, K::StatsInput) => "入力",
        (L::Zh, K::StatsInput) => "输入",
        (L::Es, K::StatsInput) => "Entrada",

        (L::En, K::StatsOutput) => "Output",
        (L::Ko, K::StatsOutput) => "출력",
        (L::Jp, K::StatsOutput) => "出力",
        (L::Zh, K::StatsOutput) => "输出",
        (L::Es, K::StatsOutput) => "Salida",

        (L::En, K::StatsCacheRead) => "Cache read",
        (L::Ko, K::StatsCacheRead) => "캐시 읽기",
        (L::Jp, K::StatsCacheRead) => "キャッシュ読取",
        (L::Zh, K::StatsCacheRead) => "缓存读取",
        (L::Es, K::StatsCacheRead) => "Lectura de caché",

        (L::En, K::StatsCacheWrite) => "Cache write",
        (L::Ko, K::StatsCacheWrite) => "캐시 쓰기",
        (L::Jp, K::StatsCacheWrite) => "キャッシュ書込",
        (L::Zh, K::StatsCacheWrite) => "缓存写入",
        (L::Es, K::StatsCacheWrite) => "Escritura de caché",

        (L::En, K::StatsRequests) => "Requests",
        (L::Ko, K::StatsRequests) => "요청 수",
        (L::Jp, K::StatsRequests) => "リクエスト数",
        (L::Zh, K::StatsRequests) => "请求次数",
        (L::Es, K::StatsRequests) => "Solicitudes",

        (L::En, K::StatsEstimatedCost) => "Estimated cost",
        (L::Ko, K::StatsEstimatedCost) => "예상 비용",
        (L::Jp, K::StatsEstimatedCost) => "推定コスト",
        (L::Zh, K::StatsEstimatedCost) => "预估费用",
        (L::Es, K::StatsEstimatedCost) => "Costo estimado",

        (L::En, K::StatsUnknown) => "unknown",
        (L::Ko, K::StatsUnknown) => "알 수 없음",
        (L::Jp, K::StatsUnknown) => "不明",
        (L::Zh, K::StatsUnknown) => "未知",
        (L::Es, K::StatsUnknown) => "desconocido",

        // --- /jobs ---
        (L::En, K::JobsCancelling) => "cancelling background job {call_id}",
        (L::Ko, K::JobsCancelling) => "백그라운드 작업 {call_id}을(를) 취소하는 중입니다",
        (L::Jp, K::JobsCancelling) => "バックグラウンドジョブ {call_id} をキャンセルしています",
        (L::Zh, K::JobsCancelling) => "正在取消后台任务 {call_id}",
        (L::Es, K::JobsCancelling) => "cancelando tarea en segundo plano {call_id}",

        (L::En, K::JobsCancelFailed) => "could not cancel background job {call_id}: {refusal}",
        (L::Ko, K::JobsCancelFailed) => "백그라운드 작업 {call_id}을(를) 취소하지 못했습니다: {refusal}",
        (L::Jp, K::JobsCancelFailed) => "バックグラウンドジョブ {call_id} をキャンセルできませんでした: {refusal}",
        (L::Zh, K::JobsCancelFailed) => "无法取消后台任务 {call_id}：{refusal}",
        (L::Es, K::JobsCancelFailed) => "no se pudo cancelar la tarea en segundo plano {call_id}: {refusal}",

        (L::En, K::JobsRefreshFailed) => "could not refresh the background jobs; the rows may be stale: {error}",
        (L::Ko, K::JobsRefreshFailed) => {
            "백그라운드 작업 목록을 새로고침하지 못했습니다. 표시된 항목이 최신이 아닐 수 있습니다: {error}"
        }
        (L::Jp, K::JobsRefreshFailed) => {
            "バックグラウンドジョブ一覧を更新できませんでした。表示が古い可能性があります: {error}"
        }
        (L::Zh, K::JobsRefreshFailed) => "无法刷新后台任务列表；显示内容可能已过期：{error}",
        (L::Es, K::JobsRefreshFailed) => {
            "no se pudieron actualizar las tareas en segundo plano; la lista puede estar desactualizada: {error}"
        }

        (L::En, K::JobsNotTerminal) => "job {label} is a tool call; only a background terminal can be cancelled here",
        (L::Ko, K::JobsNotTerminal) => {
            "작업 {label}은(는) 도구 호출입니다. 여기서는 백그라운드 터미널만 취소할 수 있습니다"
        }
        (L::Jp, K::JobsNotTerminal) => {
            "ジョブ {label} はツール呼び出しです。ここではバックグラウンド端末のみキャンセルできます"
        }
        (L::Zh, K::JobsNotTerminal) => "任务 {label} 是工具调用；此处仅支持取消后台终端",
        (L::Es, K::JobsNotTerminal) => {
            "la tarea {label} es una llamada de herramienta; aquí solo se pueden cancelar terminales en segundo plano"
        }

        (L::En, K::JobsRefusalUnknown) => "this session does not know that job",
        (L::Ko, K::JobsRefusalUnknown) => "이 세션에서 해당 작업을 찾을 수 없습니다",
        (L::Jp, K::JobsRefusalUnknown) => "このセッションにはそのジョブが存在しません",
        (L::Zh, K::JobsRefusalUnknown) => "当前会话中未找到该任务",
        (L::Es, K::JobsRefusalUnknown) => "esta sesión no conoce esa tarea",

        (L::En, K::JobsRefusalFinal) => "the job already ended",
        (L::Ko, K::JobsRefusalFinal) => "작업이 이미 끝났습니다",
        (L::Jp, K::JobsRefusalFinal) => "ジョブはすでに終了しています",
        (L::Zh, K::JobsRefusalFinal) => "任务已结束",
        (L::Es, K::JobsRefusalFinal) => "la tarea ya terminó",

        (L::En, K::JobsRefusalNotCancellable) => "the job is not a background terminal",
        (L::Ko, K::JobsRefusalNotCancellable) => "백그라운드 터미널 작업이 아닙니다",
        (L::Jp, K::JobsRefusalNotCancellable) => "バックグラウンド端末ジョブではありません",
        (L::Zh, K::JobsRefusalNotCancellable) => "该任务不是后台终端",
        (L::Es, K::JobsRefusalNotCancellable) => "la tarea no es una terminal en segundo plano",

        (L::En, K::JobsRefusalDefault) => "the daemon refused the cancellation",
        (L::Ko, K::JobsRefusalDefault) => "데몬이 취소를 거부했습니다",
        (L::Jp, K::JobsRefusalDefault) => "デーモンがキャンセルを拒否しました",
        (L::Zh, K::JobsRefusalDefault) => "守护进程拒绝了取消请求",
        (L::Es, K::JobsRefusalDefault) => "el daemon rechazó la cancelación",

        (L::En, K::JobsNoOutputYet) => "no output yet",
        (L::Ko, K::JobsNoOutputYet) => "아직 출력이 없습니다",
        (L::Jp, K::JobsNoOutputYet) => "まだ出力がありません",
        (L::Zh, K::JobsNoOutputYet) => "暂无输出",
        (L::Es, K::JobsNoOutputYet) => "aún sin salida",

        // --- /fork, /resume, /swarm, /links ---
        (L::En, K::ForkNoSession) => "there is no session to fork",
        (L::Ko, K::ForkNoSession) => "분기할 세션이 없습니다",
        (L::Jp, K::ForkNoSession) => "分岐できるセッションがありません",
        (L::Zh, K::ForkNoSession) => "没有可分叉的会话",
        (L::Es, K::ForkNoSession) => "no hay ninguna sesión para bifurcar",

        (L::En, K::AttachingTo) => "attaching to {target}",
        (L::Ko, K::AttachingTo) => "{target} 세션에 연결하는 중입니다",
        (L::Jp, K::AttachingTo) => "{target} に接続しています",
        (L::Zh, K::AttachingTo) => "正在连接到 {target}",
        (L::Es, K::AttachingTo) => "conectando con {target}",

        (L::En, K::ForkingBefore) => "forking before {label}",
        (L::Ko, K::ForkingBefore) => "{label} 이전 시점에서 세션을 분기하는 중입니다",
        (L::Jp, K::ForkingBefore) => "{label} の前で分岐しています",
        (L::Zh, K::ForkingBefore) => "正在从 {label} 之前分叉会话",
        (L::Es, K::ForkingBefore) => "bifurcando antes de {label}",

        (L::En, K::LinksPreviewOpen) => "enter opens this in the default browser",
        (L::Ko, K::LinksPreviewOpen) => "enter를 누르면 기본 브라우저에서 엽니다",
        (L::Jp, K::LinksPreviewOpen) => "enter で既定のブラウザで開きます",
        (L::Zh, K::LinksPreviewOpen) => "按 enter 在默认浏览器中打开",
        (L::Es, K::LinksPreviewOpen) => "enter abre esto en el navegador predeterminado",

        (L::En, K::LinksOpening) => "opening {url}",
        (L::Ko, K::LinksOpening) => "{url}을(를) 여는 중입니다",
        (L::Jp, K::LinksOpening) => "{url} を開いています",
        (L::Zh, K::LinksOpening) => "正在打开 {url}",
        (L::Es, K::LinksOpening) => "abriendo {url}",

        // --- model cycle, archive, todo ---
        (L::En, K::ModelDisconnected) => "the harness connection is gone; the model cannot change",
        (L::Ko, K::ModelDisconnected) => "하네스 연결이 끊어져 모델을 변경할 수 없습니다",
        (L::Jp, K::ModelDisconnected) => "ハーネス接続が切れているため、モデルを変更できません",
        (L::Zh, K::ModelDisconnected) => "与运行时的连接已断开，无法切换模型",
        (L::Es, K::ModelDisconnected) => "se perdió la conexión con el entorno; no se puede cambiar de modelo",

        (L::En, K::ModelShortlistEmpty) => {
            "models.shortlist is empty; add model ids under [models] in tui.toml to cycle them"
        }
        (L::Ko, K::ModelShortlistEmpty) => {
            "models.shortlist가 비어 있습니다. 순환 전환하려면 tui.toml의 [models] 아래에 모델 ID를 추가하세요"
        }
        (L::Jp, K::ModelShortlistEmpty) => {
            "models.shortlist が空です。切り替えるには tui.toml の [models] にモデル ID を追加してください"
        }
        (L::Zh, K::ModelShortlistEmpty) => "models.shortlist 为空；请在 tui.toml 的 [models] 下添加模型 ID 以循环切换",
        (L::Es, K::ModelShortlistEmpty) => {
            "models.shortlist está vacía; añade IDs de modelo bajo [models] en tui.toml para alternarlos"
        }

        (L::En, K::ArchiveLeaveCurrent) => "leave the current session before archiving it",
        (L::Ko, K::ArchiveLeaveCurrent) => "현재 세션은 다른 세션으로 이동한 뒤 보관할 수 있습니다",
        (L::Jp, K::ArchiveLeaveCurrent) => "現在のセッションをアーカイブするには、先に別のセッションへ移動してください",
        (L::Zh, K::ArchiveLeaveCurrent) => "请先离开当前会话再将其归档",
        (L::Es, K::ArchiveLeaveCurrent) => "sal de la sesión actual antes de archivarla",

        (L::En, K::TodoNotAttached) => "todo: not attached to a session",
        (L::Ko, K::TodoNotAttached) => "할 일: 연결된 세션이 없습니다",
        (L::Jp, K::TodoNotAttached) => "Todo: セッションに接続されていません",
        (L::Zh, K::TodoNotAttached) => "待办：未连接到任何会话",
        (L::Es, K::TodoNotAttached) => "todo: no hay ninguna sesión conectada",

        (L::En, K::TodoStatusUpdated) => "todo: {label} is now {status}",
        (L::Ko, K::TodoStatusUpdated) => "할 일: {label} 상태를 {status}(으)로 변경했습니다",
        (L::Jp, K::TodoStatusUpdated) => "Todo: {label} を {status} に変更しました",
        (L::Zh, K::TodoStatusUpdated) => "待办：{label} 已更新为 {status}",
        (L::Es, K::TodoStatusUpdated) => "todo: {label} ahora está en {status}",

        (L::En, K::TodoRefusalStale) => {
            "todo: the list changed on the server; refreshed without changing {label} — press the key again to apply it to the new list"
        }
        (L::Ko, K::TodoRefusalStale) => {
            "할 일: 서버에서 목록이 변경되어 {label}을(를) 바꾸지 않고 새로고침했습니다. 새 목록에 적용하려면 키를 다시 누르세요"
        }
        (L::Jp, K::TodoRefusalStale) => {
            "Todo: サーバー側で一覧が更新されたため、{label} を変更せずに再読み込みしました。適用するにはもう一度キーを押してください"
        }
        (L::Zh, K::TodoRefusalStale) => "待办：服务端列表已变更，已刷新但未修改 {label}；请再次按键以应用到新列表",
        (L::Es, K::TodoRefusalStale) => {
            "todo: la lista cambió en el servidor; se actualizó sin modificar {label}; vuelve a pulsar la tecla para aplicarlo"
        }

        (L::En, K::TodoRefusalUnknown) => "todo: {label} is no longer in the list; refreshed",
        (L::Ko, K::TodoRefusalUnknown) => "할 일: {label} 항목이 목록에서 사라져 새로고침했습니다",
        (L::Jp, K::TodoRefusalUnknown) => "Todo: {label} は一覧から削除されていたため再読み込みしました",
        (L::Zh, K::TodoRefusalUnknown) => "待办：{label} 已不在列表中，已刷新",
        (L::Es, K::TodoRefusalUnknown) => "todo: {label} ya no está en la lista; se actualizó",

        (L::En, K::TodoRefusalInvalidStatus) => {
            "todo: {status} is not a status the harness accepts; nothing was changed"
        }
        (L::Ko, K::TodoRefusalInvalidStatus) => {
            "할 일: {status}은(는) 하네스가 허용하지 않는 상태입니다. 변경하지 않았습니다"
        }
        (L::Jp, K::TodoRefusalInvalidStatus) => "Todo: {status} はハーネスが受け付けない状態です。変更されませんでした",
        (L::Zh, K::TodoRefusalInvalidStatus) => "待办：运行时不接受状态 {status}；未作更改",
        (L::Es, K::TodoRefusalInvalidStatus) => "todo: el entorno no acepta el estado {status}; no se cambió nada",

        (L::En, K::TodoRefusalInvalidBlocker) => {
            "todo: {label} is blocked on nothing; the harness needs a blocker note before it can be marked blocked"
        }
        (L::Ko, K::TodoRefusalInvalidBlocker) => {
            "할 일: {label}에 차단 사유가 없습니다. 차단 상태로 표시하려면 차단 메모가 필요합니다"
        }
        (L::Jp, K::TodoRefusalInvalidBlocker) => {
            "Todo: {label} にはブロック理由がありません。ブロック状態にする前に理由メモが必要です"
        }
        (L::Zh, K::TodoRefusalInvalidBlocker) => "待办：{label} 缺少阻塞说明；标记为阻塞前需要填写原因",
        (L::Es, K::TodoRefusalInvalidBlocker) => {
            "todo: {label} no tiene nota de bloqueo; el entorno requiere un motivo antes de marcarlo como bloqueado"
        }

        (L::En, K::TodoRefusalDefault) => "todo: the change to {label} was not applied; refreshed",
        (L::Ko, K::TodoRefusalDefault) => "할 일: {label} 변경 사항이 적용되지 않아 목록을 새로고침했습니다",
        (L::Jp, K::TodoRefusalDefault) => "Todo: {label} への変更は適用されませんでした。一覧を再読み込みしました",
        (L::Zh, K::TodoRefusalDefault) => "待办：对 {label} 的更改未生效；已刷新",
        (L::Es, K::TodoRefusalDefault) => "todo: el cambio en {label} no se aplicó; se actualizó",

        (L::En, K::TodoMissingId) => "todo: this item has no id, so the harness cannot address it",
        (L::Ko, K::TodoMissingId) => "할 일: 이 항목에는 ID가 없어 하네스에서 수정할 수 없습니다",
        (L::Jp, K::TodoMissingId) => "Todo: この項目には ID がないため、ハーネスで更新できません",
        (L::Zh, K::TodoMissingId) => "待办：此项没有 ID，运行时无法定位修改",
        (L::Es, K::TodoMissingId) => "todo: este elemento no tiene ID y el entorno no puede modificarlo",

        // --- queue, plan mode, reply language ---
        (L::En, K::QueueDisconnected) => "the harness connection is gone; the messages wait for it to come back",
        (L::Ko, K::QueueDisconnected) => "하네스 연결이 끊어졌습니다. 연결이 복구될 때까지 메시지가 대기합니다",
        (L::Jp, K::QueueDisconnected) => "ハーネス接続が切れています。再接続までメッセージは待機します",
        (L::Zh, K::QueueDisconnected) => "与运行时的连接已断开；消息将等待连接恢复",
        (L::Es, K::QueueDisconnected) => "se perdió la conexión con el entorno; los mensajes esperarán a que vuelva",

        (L::En, K::QueueStoppingToDeliver) => "stopping the turn to deliver the queued messages now",
        (L::Ko, K::QueueStoppingToDeliver) => "대기 중인 메시지를 바로 전달하기 위해 현재 턴을 중지합니다",
        (L::Jp, K::QueueStoppingToDeliver) => "キュー内のメッセージをすぐ送信するため、現在のターンを停止します",
        (L::Zh, K::QueueStoppingToDeliver) => "正在停止当前轮次以立即发送排队消息",
        (L::Es, K::QueueStoppingToDeliver) => "deteniendo el turno para entregar ahora los mensajes en cola",

        (L::En, K::QueueEmpty) => "no message is queued",
        (L::Ko, K::QueueEmpty) => "대기 중인 메시지가 없습니다",
        (L::Jp, K::QueueEmpty) => "キューにメッセージはありません",
        (L::Zh, K::QueueEmpty) => "没有排队中的消息",
        (L::Es, K::QueueEmpty) => "no hay mensajes en cola",

        (L::En, K::PlanDisconnected) => "the harness connection is gone; plan mode cannot change",
        (L::Ko, K::PlanDisconnected) => "하네스 연결이 끊어져 계획 모드를 변경할 수 없습니다",
        (L::Jp, K::PlanDisconnected) => "ハーネス接続が切れているため、プランモードを変更できません",
        (L::Zh, K::PlanDisconnected) => "与运行时的连接已断开，无法切换计划模式",
        (L::Es, K::PlanDisconnected) => "se perdió la conexión con el entorno; no se puede cambiar el modo de plan",

        (L::En, K::ReplyLanguageDisconnected) => "Reply language requires a daemon connection.",
        (L::Ko, K::ReplyLanguageDisconnected) => "응답 언어를 변경하려면 데몬에 연결되어 있어야 합니다.",
        (L::Jp, K::ReplyLanguageDisconnected) => "応答言語の変更にはデーモン接続が必要です。",
        (L::Zh, K::ReplyLanguageDisconnected) => "更改回复语言需要连接到守护进程。",
        (L::Es, K::ReplyLanguageDisconnected) => "El idioma de respuesta requiere conexión con el daemon.",
    };
    Some(text)
}

/// Format the `/stats` token usage report in `lang`, preserving exact English
/// wording for `Language::En`.
pub fn format_stats(lang: Language, report: &UsageReport) -> String {
    let mut out = String::with_capacity(160);
    out.push_str(super::action(lang, ActionKey::StatsHeader));
    out.push('\n');
    push_usage_lines(lang, &mut out, report);
    out
}

/// Append the localized token/cost lines of `report` without a trailing newline.
pub(crate) fn push_usage_lines(lang: Language, out: &mut String, report: &UsageReport) {
    let label = |key| super::action(lang, key);
    let unknown = label(ActionKey::StatsUnknown);
    let totals = &report.totals;
    for (index, (key, value)) in [
        (ActionKey::StatsInput, totals.input),
        (ActionKey::StatsOutput, totals.output),
        (ActionKey::StatsCacheRead, totals.cache_read_input),
        (ActionKey::StatsCacheWrite, totals.cache_creation_input),
    ]
    .into_iter()
    .enumerate()
    {
        if index > 0 {
            out.push('\n');
        }
        out.push_str(label(key));
        out.push_str(": ");
        match value {
            Some(count) => push_grouped(out, count),
            None => out.push_str(unknown),
        }
    }
    out.push('\n');
    out.push_str(label(ActionKey::StatsRequests));
    out.push_str(": ");
    push_grouped(out, totals.requests);
    out.push('\n');
    out.push_str(label(ActionKey::StatsEstimatedCost));
    out.push_str(": ");
    match report.estimated_cost {
        Some(value) => out.push_str(&value.to_string()),
        None => out.push_str(unknown),
    }
}

pub(crate) fn push_grouped(out: &mut String, mut value: u64) {
    if value < 1_000 {
        crate::tool_line::push_u64(out, value);
        return;
    }
    let mut buf = [0u8; 20];
    let mut idx = buf.len();
    while value > 0 {
        idx -= 1;
        buf[idx] = b'0' + (value % 10) as u8;
        value /= 10;
    }
    let digits = &buf[idx..];
    for (pos, &byte) in digits.iter().enumerate() {
        if pos > 0 && (digits.len() - pos).is_multiple_of(3) {
            out.push(',');
        }
        out.push(byte as char);
    }
}

/// Localize standard `sdk_bridge::messages::describe` failure prefixes
/// (`"<en prefix>: <reason>"` or exact `"<en prefix>"`) while keeping the
/// English text verbatim when `lang == Language::En` and preserving custom text.
pub(crate) fn localize_command_failure<'a>(lang: Language, message: &'a str) -> std::borrow::Cow<'a, str> {
    if lang == Language::En {
        return std::borrow::Cow::Borrowed(message);
    }
    let (prefix, rest) = match message.split_once(": ") {
        Some((prefix, rest)) => (prefix, Some(rest)),
        None => (message, None),
    };
    let Some(translated) = translate_command_failure_prefix(lang, prefix) else {
        return std::borrow::Cow::Borrowed(message);
    };
    match rest {
        Some(rest) => {
            let localized_rest = localize_command_failure_detail(lang, rest);
            std::borrow::Cow::Owned(format!("{translated}: {localized_rest}"))
        }
        None => std::borrow::Cow::Borrowed(translated),
    }
}

fn localize_command_failure_detail<'a>(lang: Language, detail: &'a str) -> std::borrow::Cow<'a, str> {
    use Language as L;
    let fixed = match (lang, detail) {
        (L::Ko, "a turn is running, so there is no failed turn to continue") => {
            Some("턴이 실행 중이므로 이어서 실행할 실패한 턴이 없습니다")
        }
        (L::Jp, "a turn is running, so there is no failed turn to continue") => {
            Some("ターンを実行中のため再開できる失敗ターンはありません")
        }
        (L::Zh, "a turn is running, so there is no failed turn to continue") => {
            Some("当前有正在运行的回合，没有可继续的失败回合")
        }
        (L::Es, "a turn is running, so there is no failed turn to continue") => {
            Some("hay un turno en curso, por lo que no hay ningún turno fallido para continuar")
        }
        (L::Ko, "nothing has failed in this session; there is no turn to continue") => {
            Some("이 세션에서 실패한 턴이 없어 이어서 실행할 수 없습니다")
        }
        (L::Jp, "nothing has failed in this session; there is no turn to continue") => {
            Some("このセッションでは失敗したターンがなく再開できません")
        }
        (L::Zh, "nothing has failed in this session; there is no turn to continue") => {
            Some("此会话中没有失败的回合，无可继续执行")
        }
        (L::Es, "nothing has failed in this session; there is no turn to continue") => {
            Some("nada ha fallado en esta sesión; no hay ningún turno para continuar")
        }
        (L::Ko, "that run has not stopped, so there is nothing to retry") => {
            Some("해당 실행이 아직 끝나지 않아 재시도할 내용이 없습니다")
        }
        (L::Jp, "that run has not stopped, so there is nothing to retry") => {
            Some("その実行はまだ終了していないため再試行できません")
        }
        (L::Zh, "that run has not stopped, so there is nothing to retry") => Some("该次运行尚未停止，没有可重试的内容"),
        (L::Es, "that run has not stopped, so there is nothing to retry") => {
            Some("esa ejecución no se ha detenido, por lo que no hay nada que reintentar")
        }
        (L::Ko, "the run named is not current in this session; nothing was started") => {
            Some("지정한 실행이 이 세션의 최신 실행이 아닙니다. 새로 시작하지 않았습니다")
        }
        (L::Jp, "the run named is not current in this session; nothing was started") => {
            Some("指定された実行はこのセッションの最新ではありません。開始しませんでした")
        }
        (L::Zh, "the run named is not current in this session; nothing was started") => {
            Some("指定的运行不是当前会话的最新运行；未启动新回合")
        }
        (L::Es, "the run named is not current in this session; nothing was started") => {
            Some("la ejecución indicada no es la actual en esta sesión; no se inició nada")
        }
        _ => None,
    };
    if let Some(text) = fixed {
        return std::borrow::Cow::Borrowed(text);
    }
    if let Some(current) = detail
        .strip_prefix("the run named is no longer current (`")
        .and_then(|s| s.strip_suffix("` is), so that work has moved on; nothing was started"))
    {
        let formatted = match lang {
            L::En => return std::borrow::Cow::Borrowed(detail),
            L::Ko => {
                format!(
                    "지정한 실행은 더 이상 최신이 아니며(현재 실행: `{current}`) 작업이 이미 진행되었습니다. 새로 시작하지 않았습니다"
                )
            }
            L::Jp => {
                format!(
                    "指定された実行は最新ではないため（現在: `{current}`）作業は先に進んでいます。開始しませんでした"
                )
            }
            L::Zh => format!("指定的运行已不再是最新（当前为 `{current}`），任务已继续推进；未启动新回合"),
            L::Es => {
                format!(
                    "la ejecución indicada ya no es la actual (la actual es `{current}`), así que el trabajo ha avanzado; no se inició nada"
                )
            }
        };
        return std::borrow::Cow::Owned(formatted);
    }
    if let Some(cause) = detail
        .strip_prefix("the last turn ended as `")
        .or_else(|| detail.strip_prefix("that run ended as `"))
        .and_then(|s| s.strip_suffix("`, which retrying would not change; nothing was started"))
    {
        let formatted = match lang {
            L::En => return std::borrow::Cow::Borrowed(detail),
            L::Ko => {
                format!("마지막 턴이 `{cause}` 상태로 끝나 재시도해도 달라지지 않습니다. 새로 시작하지 않았습니다")
            }
            L::Jp => format!("前回のターンは `{cause}` で終了しており再試行しても変わりません。開始しませんでした"),
            L::Zh => format!("上一回合以 `{cause}` 结束，重试不会改变结果；未启动新回合"),
            L::Es => {
                format!("el último turno terminó como `{cause}`, lo cual reintentar no cambiaría; no se inició nada")
            }
        };
        return std::borrow::Cow::Owned(formatted);
    }
    std::borrow::Cow::Borrowed(detail)
}

fn translate_command_failure_prefix(lang: Language, prefix: &str) -> Option<&'static str> {
    use Language as L;
    let index = match prefix {
        "could not send the message" => 0,
        "could not run the command" => 1,
        "could not run the package command" => 2,
        "could not read session token usage" => 3,
        "could not read the tool process usage" => 4,
        "could not read the session details" => 5,
        "could not clear model context" => 6,
        "could not compact model context" => 7,
        "could not switch the model" => 8,
        "could not set the reasoning effort" => 9,
        "could not list the models" => 10,
        "could not list the sessions" => 11,
        "could not list the session tools" => 12,
        "could not list the recorded messages" => 13,
        "could not archive the session" => 14,
        "could not restore the session" => 15,
        "could not check the noted sessions" => 16,
        "could not list the swarm children" => 17,
        "could not list the skills" => 18,
        "could not list the background jobs" => 19,
        "could not write the HTML report" => 20,
        "could not cancel the background terminal" => 21,
        "could not read the daemon settings" => 22,
        "could not send the message into the turn" => 23,
        "could not take back the queued messages" => 24,
        "could not change the todo list" => 25,
        "could not start a new session" => 26,
        "could not attach to the session" => 27,
        "could not start the side question" => 28,
        "could not fork the session" => 29,
        "could not set the initial session title" => 30,
        "could not rename the session" => 31,
        "could not cancel the turn" => 32,
        "could not continue the failed turn" => 33,
        "could not answer the approval" => 34,
        "could not answer the question" => 35,
        _ => return None,
    };
    const KO: [&str; 36] = [
        "메시지를 보낼 수 없습니다",
        "명령을 실행할 수 없습니다",
        "패키지 명령을 실행할 수 없습니다",
        "세션 토큰 사용량을 읽을 수 없습니다",
        "도구 프로세스 사용량을 읽을 수 없습니다",
        "세션 세부 정보를 읽을 수 없습니다",
        "모델 컨텍스트를 비울 수 없습니다",
        "모델 컨텍스트를 압축할 수 없습니다",
        "모델을 전환할 수 없습니다",
        "추론 강도를 설정할 수 없습니다",
        "모델 목록을 불러올 수 없습니다",
        "세션 목록을 불러올 수 없습니다",
        "세션 도구 목록을 불러올 수 없습니다",
        "기록된 메시지 목록을 불러올 수 없습니다",
        "세션을 보관할 수 없습니다",
        "세션을 복원할 수 없습니다",
        "메모가 있는 세션을 확인할 수 없습니다",
        "스웜 하위 세션 목록을 불러올 수 없습니다",
        "스킬 목록을 불러올 수 없습니다",
        "백그라운드 작업 목록을 불러올 수 없습니다",
        "HTML 보고서를 저장할 수 없습니다",
        "백그라운드 터미널을 취소할 수 없습니다",
        "데몬 설정을 읽을 수 없습니다",
        "실행 중인 턴에 메시지를 보낼 수 없습니다",
        "대기 중인 메시지를 되돌릴 수 없습니다",
        "할 일 목록을 변경할 수 없습니다",
        "새 세션을 시작할 수 없습니다",
        "세션에 연결할 수 없습니다",
        "곁가지 질문을 시작할 수 없습니다",
        "세션을 분기할 수 없습니다",
        "초기 세션 제목을 설정할 수 없습니다",
        "세션 이름을 변경할 수 없습니다",
        "턴을 취소할 수 없습니다",
        "실패한 턴을 이어갈 수 없습니다",
        "승인 요청에 응답할 수 없습니다",
        "질문에 응답할 수 없습니다",
    ];
    const JP: [&str; 36] = [
        "メッセージを送信できませんでした",
        "コマンドを実行できませんでした",
        "パッケージコマンドを実行できませんでした",
        "セッションのトークン使用量を読み取れませんでした",
        "ツールプロセスの使用量を読み取れませんでした",
        "セッションの詳細を読み取れませんでした",
        "モデルコンテキストをクリアできませんでした",
        "モデルコンテキストを圧縮できませんでした",
        "モデルを切り替えられませんでした",
        "推論の深さを設定できませんでした",
        "モデル一覧を取得できませんでした",
        "セッション一覧を取得できませんでした",
        "セッションツール一覧を取得できませんでした",
        "記録済みメッセージ一覧を取得できませんでした",
        "セッションをアーカイブできませんでした",
        "セッションを復元できませんでした",
        "メモ付きセッションを確認できませんでした",
        "スウォームの子セッション一覧を取得できませんでした",
        "スキル一覧を取得できませんでした",
        "バックグラウンドジョブ一覧を取得できませんでした",
        "HTMLレポートを書き込めませんでした",
        "バックグラウンド端末をキャンセルできませんでした",
        "デーモン設定を読み取れませんでした",
        "実行中のターンにメッセージを送信できませんでした",
        "キュー内のメッセージを取り消せませんでした",
        "ToDoリストを変更できませんでした",
        "新しいセッションを開始できませんでした",
        "セッションに接続できませんでした",
        "サイド質問を開始できませんでした",
        "セッションをフォークできませんでした",
        "初期セッションタイトルを設定できませんでした",
        "セッション名を変更できませんでした",
        "ターンをキャンセルできませんでした",
        "失敗したターンを再開できませんでした",
        "承認リクエストに応答できませんでした",
        "質問に応答できませんでした",
    ];
    const ZH: [&str; 36] = [
        "无法发送消息",
        "无法运行命令",
        "无法运行包命令",
        "无法读取会话 token 用量",
        "无法读取工具进程用量",
        "无法读取会话详情",
        "无法清空模型上下文",
        "无法压缩模型上下文",
        "无法切换模型",
        "无法设置推理强度",
        "无法列出模型",
        "无法列出会话",
        "无法列出会话工具",
        "无法列出已记录的消息",
        "无法归档会话",
        "无法恢复会话",
        "无法检查带备注的会话",
        "无法列出集群子会话",
        "无法列出技能",
        "无法列出后台任务",
        "无法写入 HTML 报告",
        "无法取消后台终端",
        "无法读取守护进程设置",
        "无法向当前轮次发送消息",
        "无法撤回排队消息",
        "无法修改待办列表",
        "无法启动新会话",
        "无法连接到会话",
        "无法启动旁路提问",
        "无法分叉会话",
        "无法设置初始会话标题",
        "无法重命名会话",
        "无法取消当前轮次",
        "无法继续失败的轮次",
        "无法回复审批请求",
        "无法回复提问",
    ];
    const ES: [&str; 36] = [
        "no se pudo enviar el mensaje",
        "no se pudo ejecutar el comando",
        "no se pudo ejecutar el comando del paquete",
        "no se pudo leer el uso de tokens de la sesión",
        "no se pudo leer el uso del proceso de herramienta",
        "no se pudieron leer los detalles de la sesión",
        "no se pudo vaciar el contexto del modelo",
        "no se pudo compactar el contexto del modelo",
        "no se pudo cambiar de modelo",
        "no se pudo establecer el esfuerzo de razonamiento",
        "no se pudieron listar los modelos",
        "no se pudieron listar las sesiones",
        "no se pudieron listar las herramientas de la sesión",
        "no se pudieron listar los mensajes guardados",
        "no se pudo archivar la sesión",
        "no se pudo restaurar la sesión",
        "no se pudieron comprobar las sesiones con notas",
        "no se pudieron listar las sesiones hijas del enjambre",
        "no se pudieron listar las habilidades",
        "no se pudieron listar las tareas en segundo plano",
        "no se pudo escribir el informe HTML",
        "no se pudo cancelar el terminal en segundo plano",
        "no se pudo leer la configuración del demonio",
        "no se pudo enviar el mensaje al turno en curso",
        "no se pudieron retirar los mensajes en cola",
        "no se pudo modificar la lista de tareas",
        "no se pudo iniciar una nueva sesión",
        "no se pudo conectar a la sesión",
        "no se pudo iniciar la pregunta lateral",
        "no se pudo bifurcar la sesión",
        "no se pudo establecer el título inicial de la sesión",
        "no se pudo renombrar la sesión",
        "no se pudo cancelar el turno",
        "no se pudo continuar el turno fallido",
        "no se pudo responder a la aprobación",
        "no se pudo responder a la pregunta",
    ];
    match lang {
        L::En => None,
        L::Ko => Some(KO[index]),
        L::Jp => Some(JP[index]),
        L::Zh => Some(ZH[index]),
        L::Es => Some(ES[index]),
    }
}

#[cfg(test)]
mod command_failure_i18n_tests {
    use super::*;

    #[test]
    fn command_failure_prefixes_preserve_english_and_localize_korean() {
        assert_eq!(
            localize_command_failure(Language::En, "could not run the command: Usage: /goal"),
            "could not run the command: Usage: /goal"
        );
        assert_eq!(
            localize_command_failure(Language::Ko, "could not run the command: Usage: /goal"),
            "명령을 실행할 수 없습니다: Usage: /goal"
        );
        assert_eq!(
            localize_command_failure(Language::Ko, "could not send the message: socket closed"),
            "메시지를 보낼 수 없습니다: socket closed"
        );
        assert_eq!(
            localize_command_failure(Language::Ko, "custom error: keep verbatim"),
            "custom error: keep verbatim"
        );
        assert_eq!(
            localize_command_failure(
                Language::Ko,
                "could not continue the failed turn: the last turn ended as `user_cancelled`, which retrying would not change; nothing was started",
            ),
            "실패한 턴을 이어갈 수 없습니다: 마지막 턴이 `user_cancelled` 상태로 끝나 재시도해도 달라지지 않습니다. 새로 시작하지 않았습니다"
        );
        assert_eq!(
            localize_command_failure(
                Language::Ko,
                "could not continue the failed turn: that run ended as `completed`, which retrying would not change; nothing was started",
            ),
            "실패한 턴을 이어갈 수 없습니다: 마지막 턴이 `completed` 상태로 끝나 재시도해도 달라지지 않습니다. 새로 시작하지 않았습니다"
        );
        assert_eq!(
            localize_command_failure(
                Language::Ko,
                "could not continue the failed turn: that run has not stopped, so there is nothing to retry",
            ),
            "실패한 턴을 이어갈 수 없습니다: 해당 실행이 아직 끝나지 않아 재시도할 내용이 없습니다"
        );
        assert_eq!(
            localize_command_failure(
                Language::Ko,
                "could not continue the failed turn: the run named is no longer current (`run_2` is), so that work has moved on; nothing was started",
            ),
            "실패한 턴을 이어갈 수 없습니다: 지정한 실행은 더 이상 최신이 아니며(현재 실행: `run_2`) 작업이 이미 진행되었습니다. 새로 시작하지 않았습니다"
        );
        assert_eq!(
            localize_command_failure(
                Language::En,
                "could not continue the failed turn: the last turn ended as `user_cancelled`, which retrying would not change; nothing was started",
            ),
            "could not continue the failed turn: the last turn ended as `user_cancelled`, which retrying would not change; nothing was started"
        );
    }
}
