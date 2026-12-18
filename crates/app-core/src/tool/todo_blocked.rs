//! Validation for the `blocked` todo status.
//!
//! A blocked item names what it waits on. The note is what makes the status
//! useful: without it the reader only learns that something stopped, which
//! reads as work the agent abandoned. Everything here runs before the list is
//! saved, so a stored todo never carries a blocked status without a reason or a
//! reason without a blocked status.

use super::TodoItem;
use crate::todo::TODO_BLOCKER_MAX_CHARS;
use anyhow::{Result, bail};

/// Trim every incoming blocker note, drop it off an item that is not blocked,
/// and reject a blocked item that carries no note.
///
/// A note on an item that moved on would outlive the block it describes and
/// read as a live reason, so the status alone decides whether a note is stored.
pub(super) fn normalize(todos: &mut Option<Vec<TodoItem>>) -> Result<()> {
    let Some(todos) = todos.as_mut() else {
        return Ok(());
    };
    for todo in todos.iter_mut() {
        let note = todo
            .blocker
            .take()
            .map(|note| note.trim().to_string())
            .filter(|note| !note.is_empty());
        if !crate::todo::todo_status_is_blocked(&todo.status) {
            continue;
        }
        let Some(note) = note else {
            bail!(
                "todo {:?} is blocked without a `blocker`: say what the item waits on, or use pending",
                todo.id
            );
        };
        let length = note.chars().count();
        if length > TODO_BLOCKER_MAX_CHARS {
            bail!(
                "todo {:?} has a {length}-character `blocker`; the limit is {TODO_BLOCKER_MAX_CHARS}",
                todo.id
            );
        }
        todo.blocker = Some(note);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::todo::{FollowUpKind, FollowUpPolicy, TodoItem, TodoSnapshot};

    fn item(id: &str, status: &str, blocker: Option<&str>) -> TodoItem {
        TodoItem {
            id: id.to_string(),
            content: format!("task {id}"),
            status: status.to_string(),
            priority: "high".to_string(),
            blocker: blocker.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn todo_blocked_item_is_not_done_for_completion_or_follow_up() {
        let blocked = item("t1", "blocked", Some("the CI queue is down"));
        let todos = vec![blocked, item("t2", "completed", None)];

        // Completion: a list whose only open item is blocked is not finished.
        assert!(crate::todo::is_incomplete_todo(&todos[0]));
        assert!(!crate::todo::todo_status_is_completed("blocked"));

        // Follow-up: the policy pokes for the blocked item instead of
        // announcing that every todo is done.
        let mut policy = FollowUpPolicy::new(true);
        let decision = policy.decide(&TodoSnapshot {
            todos,
            ..Default::default()
        });
        let kind = decision.follow_up.map(|follow_up| follow_up.kind);
        assert_eq!(kind, Some(FollowUpKind::IncompleteTodos));
    }
}
