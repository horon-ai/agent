//! Tasks scheduled for the ambient agent itself: when they wake it, and when
//! they are done.

use horon_agent_time::Timestamp;

use super::{ScheduledItem, ScheduledQueue};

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
    Some((next - Timestamp::now()).whole_seconds().max(0) as u64 + 1)
}

impl ScheduledQueue {
    /// Take out the tasks that were due when a cycle began at `began`: it has
    /// worked on them. One that repeats stays, as it is due next.
    pub(super) fn finish_cycle(&mut self, began: Timestamp) -> anyhow::Result<()> {
        let before = self.items().len();
        let mut kept = Vec::with_capacity(before);
        let mut finished = 0;
        for item in self.items() {
            if item.target.is_direct_delivery() || item.scheduled_for > began {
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
    use super::{for_cycle, next_wake, secs_until_any};
    use crate::ambient::{Priority, ScheduleTarget, ScheduledItem, ScheduledQueue};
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
        for item in [
            item("later", 60, ScheduleTarget::Ambient),
            item("due", -5, ScheduleTarget::Ambient),
            item("reminder", -5, session),
        ] {
            queue.try_push(item).unwrap();
        }
        let ids = |items: &[ScheduledItem]| items.iter().map(|item| item.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&for_cycle(queue.items())), ["due", "later"]);

        queue.finish_cycle(Timestamp::now()).unwrap();
        assert_eq!(
            ids(ScheduledQueue::load(path.clone()).unwrap().items()),
            ["later", "reminder"]
        );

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
    }
}
