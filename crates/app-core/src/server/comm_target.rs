//! The members a swarm request names, as session ids.
//!
//! A model knows a worker by the `label` it spawned it with or by the friendly
//! name in the list, and the tool promises that both work. The handlers look
//! members up by session id, so a name becomes one here, before any of them.

use super::SwarmMember;
use crate::protocol::Request;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

/// `request` with every member it names by a unique name replaced by its id.
///
/// A name that fits nobody, or more than one, stays as it is, and the handler
/// answers with the text that was asked for.
pub(super) async fn by_session_id(
    mut request: Request,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
) -> Request {
    let (caller, targets): (&str, Vec<&mut String>) = match &mut request {
        Request::CommMessage {
            from_session,
            to_session: Some(target),
            to_swarm: None,
            ..
        } => (from_session, vec![target]),
        Request::CommStop {
            session_id,
            target_session,
            ..
        }
        | Request::CommAssignRole {
            session_id,
            target_session,
            ..
        }
        | Request::CommSummary {
            session_id,
            target_session,
            ..
        }
        | Request::CommStatus {
            session_id,
            target_session,
            ..
        }
        | Request::CommReadContext {
            session_id,
            target_session,
            ..
        }
        | Request::CommAssignTask {
            session_id,
            target_session: Some(target_session),
            ..
        }
        | Request::CommAssignNext {
            session_id,
            target_session: Some(target_session),
            ..
        }
        | Request::CommTaskControl {
            session_id,
            target_session: Some(target_session),
            ..
        } => (session_id, vec![target_session]),
        Request::CommAwaitMembers {
            session_id,
            session_ids,
            ..
        } => (session_id, session_ids.iter_mut().collect()),
        _ => return request,
    };
    let members = swarm_members.read().await;
    if let Some(swarm) = members.get(caller).and_then(|member| member.swarm_id.as_deref()) {
        for target in targets {
            if let Some(id) = named(&members, swarm, target.trim()) {
                *target = id;
            }
        }
    }
    request
}

/// The first of `ids` that is neither a member now nor a stored session.
///
/// Waiting for one that left the swarm is over, but one that never was has to
/// be an error: a mistyped name would otherwise count as a finished worker.
pub(super) async fn never_was(
    ids: &[String],
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
) -> Option<String> {
    let absent: Vec<String> = {
        let members = swarm_members.read().await;
        ids.iter().filter(|id| !members.contains_key(*id)).cloned().collect()
    };
    if absent.is_empty() {
        return None;
    }
    let search = move || {
        let stored = |id: &String| crate::session::Session::lightweight_working_directory(id).is_ok();
        absent.into_iter().find(|id| !stored(id))
    };
    match tokio::task::spawn_blocking(search).await {
        Ok(unknown) => unknown,
        Err(error) => {
            crate::logging::warn(&format!("SWARM_AWAIT_LOOKUP_FAILED error={error}"));
            None
        }
    }
}

fn named(members: &HashMap<String, SwarmMember>, swarm: &str, name: &str) -> Option<String> {
    if name.is_empty() || members.contains_key(name) {
        return None;
    }
    let mut matches = members.values().filter(|member| {
        member.swarm_id.as_deref() == Some(swarm)
            && [&member.friendly_name, &member.task_label]
                .into_iter()
                .any(|known| known.as_deref() == Some(name))
    });
    let found = matches.next()?.session_id.clone();
    matches.next().is_none().then_some(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use horon_agent_swarm_core::SwarmMemberRecord;

    fn members(names: &[(&str, &str, &str)]) -> Arc<RwLock<HashMap<String, SwarmMember>>> {
        let members = names.iter().map(|(id, friendly, label)| {
            let (sender, _) = tokio::sync::mpsc::unbounded_channel();
            let record = SwarmMemberRecord {
                session_id: (*id).to_string(),
                working_dir: None,
                swarm_id: Some("swarm".to_string()),
                swarm_enabled: true,
                status: "ready".to_string().into(),
                detail: None,
                task_label: Some((*label).to_string()),
                friendly_name: Some((*friendly).to_string()),
                report_back_to_session_id: None,
                latest_completion_report: None,
                role: "agent".to_string().into(),
                is_headless: true,
            };
            ((*id).to_string(), SwarmMember::from_record(record, sender))
        });
        Arc::new(RwLock::new(members.collect()))
    }

    #[tokio::test]
    async fn a_label_or_friendly_name_finds_the_member_when_only_one_has_it() {
        let members = members(&[("s1", "fox", "boss"), ("s2", "owl", "docs"), ("s3", "owl", "tests")]);
        let request = Request::CommAwaitMembers {
            id: 1,
            session_id: "s1".to_string(),
            target_status: vec![],
            session_ids: ["docs", "tests", "owl", "s2", "nobody"].map(String::from).to_vec(),
            mode: None,
            timeout_secs: None,
            background: true,
            notify: true,
            wake: true,
        };
        let Request::CommAwaitMembers { session_ids, .. } = by_session_id(request, &members).await else {
            panic!("the request keeps its kind");
        };
        assert_eq!(session_ids, ["s2", "s3", "owl", "s2", "nobody"]);
    }
}
