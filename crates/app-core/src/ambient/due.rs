//! Tasks scheduled for the ambient agent itself: when they wake it, and when
//! they are done.

use horon_agent_time::{Duration as TimeDelta, Timestamp};

use super::{ScheduledItem, ScheduledQueue};

/// Whole seconds until a future moment, rounded up so a caller never wakes
/// a fraction of a second early and treats the task as not yet due. Returns
/// `None` once `at` is no longer in the future.
pub(super) fn secs_until(at: Timestamp, now: Timestamp) -> Option<u64> {
    let delta = at - now;
    if delta <= TimeDelta::ZERO {
        return None;
    }
    Some((delta.whole_seconds() as u64).saturating_add(1))
}

/// The tasks a cycle may work on, the ones that are due first. A task for a
/// session is delivered there and is none of the ambient agent's business.
pub(super) fn for_cycle(items: &[ScheduledItem]) -> Vec<ScheduledItem> {
    let mut own: Vec<_> = items
        .iter()
        .filter(|item| !item.target.is_direct_delivery())
        .cloned()
        .collect();
    own.sort_by_key(|item| item.scheduled_for);
    own
}

/// When the next of these tasks wakes the agent, but never before `not_before`:
/// one that a failing cycle leaves in the queue must not run it in a circle.
pub(super) fn next_wake(items: &[ScheduledItem], not_before: Option<Timestamp>) -> Option<Timestamp> {
    let due = items
        .iter()
        .filter(|item| !item.target.is_direct_delivery())
        .map(|item| item.scheduled_for)
        .min()?;
    Some(not_before.map_or(due, |earliest| due.max(earliest)))
}

/// Seconds until something in the queue has to be looked at, one at least: a
/// message for a session, or a task that wakes the agent.
pub(super) fn secs_until_any(items: &[ScheduledItem], not_before: Option<Timestamp>) -> Option<u64> {
    let message = items
        .iter()
        .filter(|item| item.target.is_direct_delivery())
        .map(|item| item.scheduled_for)
        .min();
    let next = next_wake(items, not_before).into_iter().chain(message).min()?;
    Some(secs_until(next, Timestamp::now()).unwrap_or(1))
}

impl ScheduledQueue {
    /// Take out the ambient tasks in `finished_ids` that a completed cycle was
    /// shown as due. One that repeats stays, as it is due next.
    pub(super) fn finish_cycle(&mut self, finished_ids: &[String]) -> anyhow::Result<()> {
        if finished_ids.is_empty() {
            return Ok(());
        }
        let before = self.items().len();
        let mut kept = Vec::with_capacity(before);
        let mut finished = 0;
        for item in self.items() {
            if item.target.is_direct_delivery() || !finished_ids.iter().any(|id| id == &item.id) {
                kept.push(item.clone());
            } else {
                finished += 1;
                kept.extend(item.after_delivery(Timestamp::now()));
            }
        }
        if finished == 0 {
            return Ok(());
        }
        self.replace(kept)
    }
}

#[cfg(test)]
mod tests {
    use super::{for_cycle, next_wake, secs_until, secs_until_any};
    use crate::ambient::{Priority, Repeat, ScheduleTarget, ScheduledItem, ScheduledQueue};
    use horon_agent_time::{Duration, Timestamp};

    fn item(id: &str, minutes: i64, target: ScheduleTarget) -> ScheduledItem {
        let now = Timestamp::now();
        ScheduledItem {
            id: id.into(),
            scheduled_for: now + Duration::minutes(minutes),
            context: id.into(),
            priority: Priority::Normal,
            target,
            created_by_session: "s".into(),
            created_at: now,
            working_dir: None,
            task_description: None,
            relevant_files: Vec::new(),
            git_branch: None,
            additional_context: None,
            repeat: None,
        }
    }

    #[test]
    fn a_cycle_sees_its_own_tasks_and_finishes_the_ones_that_were_due() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("queue.json");
        let mut queue = ScheduledQueue::load(path.clone()).unwrap();
        let session = ScheduleTarget::Session { session_id: "s".into() };
        let mut repeating = item("repeat", -2, ScheduleTarget::Ambient);
        repeating.repeat = Some(Repeat::new(Duration::minutes(15), Timestamp::now(), Some(2)));
        for item in [
            item("later", 60, ScheduleTarget::Ambient),
            item("due", -5, ScheduleTarget::Ambient),
            repeating,
            item("mid_cycle", -1, ScheduleTarget::Ambient),
            item("reminder", -5, session),
        ] {
            queue.try_push(item).unwrap();
        }
        let ids = |items: &[ScheduledItem]| items.iter().map(|item| item.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&for_cycle(queue.items())), ["due", "repeat", "mid_cycle", "later"]);

        // Only tasks shown as due to the cycle are finished; a mid-cycle task
        // and a direct session reminder remain untouched, and a repeating task
        // is rescheduled for its remaining run.
        let before_finish = Timestamp::now();
        queue
            .finish_cycle(&["due".into(), "repeat".into(), "reminder".into()])
            .unwrap();
        let reloaded = ScheduledQueue::load(path.clone()).unwrap();
        assert_eq!(ids(reloaded.items()), ["later", "repeat", "mid_cycle", "reminder"]);
        let repeated = reloaded
            .items()
            .iter()
            .find(|item| item.id == "repeat")
            .expect("repeating task stays queued");
        assert!(repeated.scheduled_for > before_finish);
        assert_eq!(repeated.repeat.as_ref().and_then(|r| r.runs_left), Some(1));

        // Taken as empty, the next task would write over the others.
        std::fs::remove_file(path.with_extension("bak")).unwrap();
        std::fs::write(&path, "[{").unwrap();
        assert!(ScheduledQueue::load(path).is_err());
    }

    #[test]
    fn a_due_task_wakes_the_agent_but_not_in_a_circle() {
        let now = Timestamp::now();
        let due = item("due", -5, ScheduleTarget::Ambient);
        assert_eq!(next_wake(&[], None), None);
        assert_eq!(
            next_wake(
                &[item("r", -9, ScheduleTarget::Session { session_id: "s".into() })],
                None
            ),
            None
        );
        assert_eq!(next_wake(std::slice::from_ref(&due), None), Some(due.scheduled_for));
        let earliest = now + Duration::minutes(10);
        let items = [due, item("r", 5, ScheduleTarget::Session { session_id: "s".into() })];
        assert_eq!(next_wake(&items, Some(earliest)), Some(earliest));
        let secs = secs_until_any(&items, Some(earliest)).unwrap();
        assert!((290..=301).contains(&secs), "the reminder comes first: {secs}");

        // Sub-second future wakes round up to 1s instead of truncating to 0s.
        assert_eq!(secs_until(now + Duration::milliseconds(250), now), Some(1));
        assert_eq!(secs_until(now + Duration::milliseconds(59_995), now), Some(60));
        assert_eq!(secs_until(now, now), None);
        assert_eq!(secs_until(now - Duration::milliseconds(1), now), None);
    }
}
