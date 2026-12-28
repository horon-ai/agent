//! `/autoreview`: a reviewer for what a turn changed.
//!
//! Only a turn the user started is followed by a review. The report wakes
//! nobody, so a review never leads to another one by itself.

use crate::agent::Agent;
use crate::bus::{Bus, BusEvent, SwarmAwaitCompleted};
use horon_agent_harness_api::RuntimeCommand;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

/// Files named to the reviewer. It reads the whole change itself.
const NAMED_FILES: usize = 40;

/// The sessions whose automatic review is still at work.
static UNDER_REVIEW: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

fn under_review() -> MutexGuard<'static, HashSet<String>> {
    UNDER_REVIEW.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the reviewer is asked to look at.
fn request(changed: &[PathBuf], working_dir: Option<&Path>) -> String {
    let mut names: Vec<String> = changed
        .iter()
        .take(NAMED_FILES)
        .map(|path| match working_dir.map(|dir| path.strip_prefix(dir)) {
            Some(Ok(inside)) => inside.display().to_string(),
            _ => path.display().to_string(),
        })
        .collect();
    if changed.len() > NAMED_FILES {
        names.push(format!("and {} more", changed.len() - NAMED_FILES));
    }
    format!("only the files that the last turn changed: {}", names.join(", "))
}

/// Start a review of the files the turn that just ended has changed.
///
/// While one is at work the changes wait: the next turn's review has them too.
pub(super) async fn after_turn(agent: &mut Agent) {
    let session_id = agent.session_id().to_string();
    let configured = crate::config::config().autoreview.enabled;
    if !agent.autoreview_enabled().unwrap_or(configured) {
        crate::tool::undo::take_changed(&session_id);
        return;
    }
    if under_review().contains(&session_id) {
        return;
    }
    let changed = crate::tool::undo::take_changed(&session_id);
    if changed.is_empty() {
        return;
    }
    let events = Bus::global().subscribe();
    let request = request(&changed, agent.working_dir().map(Path::new));
    let started =
        super::runtime_commands::execute(agent, RuntimeCommand::Review, &[request], true, serde_json::Value::Null)
            .await;
    match started {
        Ok((data, _)) => {
            if let Some(child) = data["spawned_session_id"].as_str().map(str::to_string) {
                under_review().insert(session_id.clone());
                tokio::spawn(async move {
                    super::child_reports::wait_for_end(events, &child).await;
                    under_review().remove(&session_id);
                });
            }
        }
        Err(error) => Bus::global().publish(BusEvent::SwarmAwaitCompleted(SwarmAwaitCompleted {
            session_id,
            completed: false,
            notification: format!(
                "The automatic review did not start: {error:#}\n\n/autoreview off ends these reviews."
            ),
            summary: "The automatic review did not start".to_string(),
            notify: true,
            wake: false,
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reviewer_is_told_which_files_changed() {
        let files: Vec<PathBuf> = (0..42)
            .map(|index| PathBuf::from(format!("/work/src/{index}.rs")))
            .collect();
        assert_eq!(
            request(&[files[0].clone(), "/etc/hosts".into()], Some(Path::new("/work"))),
            "only the files that the last turn changed: src/0.rs, /etc/hosts"
        );
        assert!(request(&files, None).ends_with("/work/src/39.rs, and 2 more"));
    }
}
