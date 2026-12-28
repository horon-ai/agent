//! Changes to single todos of the saved list.
//!
//! A model that has to send the whole list to complete one item writes every
//! other item again, and output is the slowest part of a request. An `update`
//! names the item and only the fields that change.

use super::TodoItem;
use anyhow::{Result, bail};
use serde_json::{Map, Value, json};

/// Apply `changes` in order. The list stays as it was when one of them fails.
pub(super) fn apply(todos: &mut Vec<TodoItem>, changes: Vec<Map<String, Value>>) -> Result<()> {
    let mut changed = todos.clone();
    for change in changes {
        let id = match change.get("id") {
            Some(Value::String(id)) => id.clone(),
            Some(Value::Number(id)) => id.to_string(),
            _ => bail!("every entry of `update` needs the `id` of its todo"),
        };
        let known = changed.iter().position(|todo| todo.id == id);
        let mut fields = match known {
            Some(at) => serde_json::to_value(&changed[at])?,
            None if change.contains_key("content") => json!({"status": "pending", "priority": "medium"}),
            None => {
                let ids: Vec<&str> = changed.iter().map(|todo| todo.id.as_str()).collect();
                bail!(
                    "no todo has the id {id:?} (the list has: {}); a new todo needs `content`",
                    ids.join(", ")
                );
            }
        };
        for (name, value) in change {
            // A field sent as null is one the model has nothing to say about.
            if !value.is_null() {
                fields[name] = value;
            }
        }
        fields["id"] = id.into();
        let todo: TodoItem = serde_json::from_value(fields)?;
        match known {
            Some(at) => changed[at] = todo,
            None => changed.push(todo),
        }
    }
    *todos = changed;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::todo::{TodoItem, load_todos};
    use crate::tool::todo::{TodoTool, todo_call_plan};
    use crate::tool::{Tool, ToolContext, ToolExecutionMode};
    use serde_json::{Value, json};

    fn states(todos: &[TodoItem]) -> Vec<(&str, &str, &str)> {
        todos
            .iter()
            .map(|todo| (todo.id.as_str(), todo.content.as_str(), todo.status.as_str()))
            .collect()
    }

    fn plan() -> Value {
        json!({"todos": [
            {"id": "1", "content": "read", "status": "in_progress", "priority": "high", "confidence": "plausible"},
            {"id": "2", "content": "fix", "status": "pending", "priority": "high", "confidence": "plausible"}
        ]})
    }

    #[tokio::test]
    async fn an_update_changes_only_what_it_names() {
        let _guard = crate::storage::lock_test_env();
        let previous_home = std::env::var_os("HORON_HOME");
        let dir = tempfile::TempDir::new().expect("tempdir");
        crate::env::set_var("HORON_HOME", dir.path());
        let session = "todo-update";
        let call = |input: Value| {
            let ctx = ToolContext {
                session_id: session.to_string(),
                message_id: session.to_string(),
                tool_call_id: "call".to_string(),
                working_dir: None,
                stdin_request_tx: None,
                graceful_shutdown_signal: None,
                execution_mode: ToolExecutionMode::Direct,
            };
            async move { TodoTool::new().execute(input, ctx).await }
        };

        let first = call(plan()).await.expect("the plan").output;
        assert_eq!(first, "Saved 2 todos: 1 in_progress, 1 pending.");
        let update = json!({"update": [
            {"id": 1, "status": "done", "group": null},
            {"id": "2", "status": "in_progress"},
            {"id": "3", "content": "test"}
        ]});
        let second = call(update).await.expect("the update").output;
        assert_eq!(second, "Saved 3 todos: 1 in_progress, 1 pending, 1 completed.");
        let expected = [
            ("1", "read", "completed"),
            ("2", "fix", "in_progress"),
            ("3", "test", "pending"),
        ];
        assert_eq!(states(&load_todos(session).expect("the list")), expected);

        // Nothing of a refused update is saved.
        for (refused, reason) in [
            (
                json!([{"id": "2", "status": "completed"}, {"id": "9", "status": "completed"}]),
                "1, 2, 3",
            ),
            (json!([{"id": "2", "status": "blocked"}]), "blocker"),
            (json!([{"id": "2", "status": "started"}]), "invalid todo status"),
            (json!([{"status": "completed"}]), "`id`"),
        ] {
            let error = call(json!({"update": refused})).await.expect_err(reason).to_string();
            assert!(error.contains(reason), "{error}");
        }
        // An update could only ever reach the first of two todos with one id.
        let mut twins = plan();
        twins["todos"][1]["id"] = json!("1");
        let error = call(twins).await.expect_err("one id twice").to_string();
        assert!(error.contains("two todos have the id \"1\""), "{error}");
        assert_eq!(states(&load_todos(session).expect("the list")), expected);

        let read = call(json!({})).await.expect("a read").output;
        let listed: Vec<TodoItem> = serde_json::from_str(&read).expect("a read returns the list");
        assert_eq!(states(&listed), expected);

        match previous_home {
            Some(home) => crate::env::set_var("HORON_HOME", home),
            None => crate::env::remove_var("HORON_HOME"),
        }
    }

    #[test]
    fn a_replay_shows_the_plan_after_every_write() {
        let mut list = Vec::new();
        let mut shown = |input: Value, output: &str| {
            let entries = todo_call_plan(&mut list, &input, output)?;
            let states: Vec<String> = entries.into_iter().map(|entry| entry.status).collect();
            Some(states.join(" "))
        };
        let update = json!({"update": [{"id": "1", "status": "completed"}]});
        assert_eq!(shown(update.clone(), ""), None, "an update of an unknown list");
        assert_eq!(shown(plan(), "").as_deref(), Some("in_progress pending"));
        assert_eq!(shown(update, "").as_deref(), Some("completed pending"));
        assert_eq!(shown(json!({}), "[]"), None, "a read shows nothing");
        let intention = json!({"plan": {"user_intention": "x"}});
        assert_eq!(shown(intention, "Saved 2 todos").as_deref(), Some("completed pending"));
        // Results from before `update` open with the list itself.
        let old = r#"[{"id":"7","content":"old","status":"pending","priority":"low"}] Goals:"#;
        assert_eq!(shown(json!({"goals": []}), old).as_deref(), Some("pending"));
    }

    #[test]
    fn new_list_completes_stringified_numeric_null_and_brace_items() {
        let mut input = super::super::TodoInput::parse(json!({"todos": [
            "{api} add endpoint",
            r#"{"content": "stringified"}"#,
            r#"{"id": "1", "content": "explicit-one", "status": "done", "priority": "high"}"#,
            {"id": 2, "content": "numeric-two", "status": null, "priority": ""},
            {"id": "", "content": "blank-id", "status": "  ", "priority": null},
        ]}))
        .expect("normalized list");
        let todos = input.next_list(&[]).expect("todos");
        let seen: Vec<_> = todos
            .iter()
            .map(|todo| [&*todo.id, &*todo.content, &*todo.status, &*todo.priority])
            .collect();
        assert_eq!(
            seen,
            [
                ["3", "{api} add endpoint", "pending", "medium"],
                ["4", "stringified", "pending", "medium"],
                ["1", "explicit-one", "completed", "high"],
                ["2", "numeric-two", "pending", "medium"],
                ["5", "blank-id", "pending", "medium"],
            ]
        );

        let mut bad = super::super::TodoInput::parse(json!({"todos": [
            {"content": "bad-status", "status": "started"}
        ]}))
        .expect("parses before status check");
        let err = bad
            .next_list(&[])
            .expect_err("invalid status must still fail")
            .to_string();
        assert!(err.contains("invalid todo status"), "{err}");
    }
}
