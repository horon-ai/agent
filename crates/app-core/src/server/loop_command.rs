//! `/loop`: one prompt again and again in a session.
//!
//! A loop is a scheduled task that comes back ([`Repeat`]), so it lives in the
//! daemon: it goes on without a client and over a restart. It is answered
//! without the session's agent, so a loop can be stopped while its turn runs.

use crate::ambient::{AmbientManager, Priority, Repeat, ScheduleRequest, ScheduleTarget, ScheduledItem};
use crate::i18n::in_language;
use anyhow::{Result, bail};
use horon_agent_time::{Duration, Timestamp};
use horon_agent_tool_types::Language;
use serde_json::{Value, json};

fn usage(lang: Language) -> String {
    in_language!(
        lang,
        "Usage: /loop [every] [xN] <prompt>, such as `/loop 10m x6 check the deploy`; /loop lists; /loop stop [id]",
        "사용법: /loop [간격] [x횟수] <지시>. 예: `/loop 10m x6 배포 확인해`. /loop는 목록, /loop stop [id]는 중지",
        "使い方: /loop [間隔] [x回数] <指示>。例: `/loop 10m x6 デプロイを確認`。/loop で一覧、/loop stop [id] で停止",
        "用法：/loop [间隔] [x次数] <指令>，例如 `/loop 10m x6 检查部署`；/loop 列出；/loop stop [id] 停止",
        "Uso: /loop [intervalo] [xN] <texto>, por ejemplo `/loop 10m x6 revisa el despliegue`; /loop las lista; /loop stop [id]",
    )
}

fn none_runs(lang: Language) -> String {
    in_language!(
        lang,
        "No loop runs in this session.",
        "이 세션에서 도는 반복이 없습니다.",
        "このセッションで実行中のループはありません。",
        "此会话没有正在运行的循环。",
        "No hay ninguna repetición en esta sesión.",
    )
}

/// How often a loop runs that names no interval.
const DEFAULT_EVERY: Duration = Duration::minutes(10);

pub(in crate::server) fn command(session_id: &str, args: &[String]) -> Result<(Value, String)> {
    let lang = crate::i18n::effective_language_for_session(session_id);
    match args {
        [] => list(session_id),
        [verb] if matches!(verb.as_str(), "list" | "status") => list(session_id),
        [verb] if is_stop(verb) => stop(session_id, None),
        [verb, id] if is_stop(verb) => stop(session_id, Some(id)),
        [verb, ..] if is_stop(verb) => bail!(usage(lang)),
        _ => start(session_id, &Loop::parse(args, lang)?),
    }
}

fn is_stop(verb: &str) -> bool {
    matches!(verb, "stop" | "cancel" | "off")
}

#[derive(Debug, PartialEq, Eq)]
struct Loop {
    every: Duration,
    times: Option<u32>,
    prompt: String,
}

impl Loop {
    fn parse(mut args: &[String], lang: Language) -> Result<Self> {
        let mut every = None;
        let mut times = None;
        while let [word, rest @ ..] = args {
            if every.is_none()
                && let Some(interval) = interval(word)
            {
                every = Some(interval);
            } else if times.is_none()
                && let Some(count) = word.strip_prefix('x')
                && let Ok(count) = count.parse::<u32>()
            {
                times = Some(count);
            } else {
                break;
            }
            args = rest;
        }
        let every = every.unwrap_or(DEFAULT_EVERY);
        if args.is_empty() || times == Some(0) {
            bail!(usage(lang));
        }
        if !(Repeat::SHORTEST..=Repeat::LIFETIME).contains(&every) {
            bail!(in_language!(
                lang,
                "A loop repeats every 1 minute to 7 days",
                "반복 간격은 1분에서 7일 사이여야 합니다",
                "ループの間隔は 1 分から 7 日までです",
                "循环间隔须在 1 分钟到 7 天之间",
                "Una repetición va de cada 1 minuto a cada 7 días",
            ));
        }
        Ok(Self {
            every,
            times,
            prompt: args.join(" ").trim().to_string(),
        })
    }
}

/// `90s`, `10m`, `2h` or `1d`.
fn interval(word: &str) -> Option<Duration> {
    let (number, unit) = word.split_at_checked(word.len().checked_sub(1)?)?;
    let Ok(number) = number.parse::<u32>().map(i64::from) else {
        return None;
    };
    Some(match unit {
        "s" => Duration::seconds(number),
        "m" => Duration::minutes(number),
        "h" => Duration::hours(number),
        "d" => Duration::days(number),
        _ => return None,
    })
}

fn start(session_id: &str, wanted: &Loop) -> Result<(Value, String)> {
    let now = Timestamp::now();
    let repeat = Repeat::new(wanted.every, now, wanted.times);
    let mut manager = AmbientManager::new()?;
    let id = manager.schedule(ScheduleRequest {
        wake_in_minutes: None,
        wake_at: Some(now),
        context: wanted.prompt.clone(),
        priority: Priority::Normal,
        target: ScheduleTarget::Session {
            session_id: session_id.to_owned(),
        },
        created_by_session: session_id.to_owned(),
        working_dir: None,
        task_description: None,
        relevant_files: Vec::new(),
        git_branch: None,
        additional_context: None,
        repeat: Some(repeat),
    })?;
    let loops = of_session(&manager, session_id);
    let started = loops
        .iter()
        .find(|item| item.id == id)
        .map_or_else(|| id.clone(), |item| describe(item, session_id));
    crate::tool::ambient::nudge_schedule_runner();
    Ok((
        json!({"started": id, "loops": data(&loops)}),
        in_language!(
            crate::i18n::effective_language_for_session(session_id),
            "Started {started}",
            "시작함: {started}",
            "開始しました: {started}",
            "已开始：{started}",
            "Iniciada: {started}",
        ),
    ))
}

fn list(session_id: &str) -> Result<(Value, String)> {
    let manager = AmbientManager::new()?;
    let loops = of_session(&manager, session_id);
    let message = if loops.is_empty() {
        let lang = crate::i18n::effective_language_for_session(session_id);
        format!("{}\n{}", none_runs(lang), usage(lang))
    } else {
        let lines: Vec<String> = loops.iter().map(|item| describe(item, session_id)).collect();
        lines.join("\n")
    };
    Ok((json!({"loops": data(&loops)}), message))
}

fn stop(session_id: &str, id: Option<&str>) -> Result<(Value, String)> {
    let mut manager = AmbientManager::new()?;
    let stopped: Vec<String> = of_session(&manager, session_id)
        .iter()
        .filter(|item| id.is_none_or(|id| item.id == id))
        .map(|item| item.id.clone())
        .collect();
    for id in &stopped {
        manager.cancel_schedule(id)?;
    }
    let lang = crate::i18n::effective_language_for_session(session_id);
    let message = match (stopped.is_empty(), id) {
        (false, _) => {
            let ids = stopped.join(", ");
            in_language!(
                lang,
                "Stopped {ids}. A turn that is running goes on.",
                "{ids} 반복을 멈췄습니다. 지금 진행 중인 턴은 계속됩니다.",
                "{ids} を停止しました。実行中のターンは続きます。",
                "已停止 {ids}。正在运行的回合会继续。",
                "Se detuvo {ids}. El turno en curso continúa.",
            )
        }
        (true, Some(id)) => bail!(in_language!(
            lang,
            "No loop {id} runs in this session",
            "이 세션에서 도는 반복 중에 {id}이(가) 없습니다",
            "このセッションにループ {id} はありません",
            "此会话中没有循环 {id}",
            "No hay ninguna repetición {id} en esta sesión",
        )),
        (true, None) => none_runs(lang),
    };
    Ok((
        json!({"stopped": stopped, "loops": data(&of_session(&manager, session_id))}),
        message,
    ))
}

/// Whether a loop waits for its next run. Only the daemon delivers it, so the
/// daemon does not leave as idle while one does.
pub(in crate::server) fn keeps_daemon() -> bool {
    AmbientManager::new().is_ok_and(|manager| {
        manager
            .queue()
            .items()
            .iter()
            .any(|item| item.repeat.is_some() && item.target.is_direct_delivery())
    })
}

/// The loops of a session, the next one due first.
fn of_session<'a>(manager: &'a AmbientManager, session_id: &str) -> Vec<&'a ScheduledItem> {
    let mut loops: Vec<_> = manager
        .queue()
        .items()
        .iter()
        .filter(|item| {
            item.repeat.is_some()
                && matches!(&item.target, ScheduleTarget::Session { session_id: target } if target == session_id)
        })
        .collect();
    loops.sort_by_key(|item| item.scheduled_for);
    loops
}

fn data(loops: &[&ScheduledItem]) -> Vec<Value> {
    loops
        .iter()
        .map(|item| {
            json!({
                "id": item.id,
                "prompt": item.context,
                "next": item.scheduled_for,
                "every_secs": item.repeat.as_ref().map(|repeat| repeat.every_secs),
                "until": item.repeat.as_ref().map(|repeat| repeat.until),
                "runs_left": item.repeat.as_ref().and_then(|repeat| repeat.runs_left),
            })
        })
        .collect()
}

fn describe(item: &ScheduledItem, session_id: &str) -> String {
    let mut lines = item.context.lines();
    let first = lines.next().map_or("", str::trim_end);
    let more = if lines.next().is_some() { " …" } else { "" };
    match &item.repeat {
        Some(repeat) => format!(
            "{} ({}): {first}{more}",
            item.id,
            crate::tool::ambient::describe_repeat_in(
                repeat,
                session_id,
                crate::i18n::effective_language_for_session(session_id),
            ),
        ),
        None => format!("{}: {first}{more}", item.id),
    }
}

#[cfg(test)]
#[path = "loop_command_tests.rs"]
mod tests;
