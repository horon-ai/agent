//! What reaches Tern while it has no prompt open: news of children and the
//! turns the daemon starts itself.

use super::super::tests::connection_core::{daemon_pair, offer_models, prompt, scripted_daemon, start_client_with};
use super::super::*;
use super::runtime_tests::initialize_as;
use serde_json::json;

#[tokio::test]
async fn children_and_replies_outside_a_prompt_reach_tern_and_no_other_client() {
    for (name, shown) in [("tern", true), ("zed", false)] {
        let (connector, _daemons) = scripted_daemon();
        let mut client = start_client_with(Some(connector));
        initialize_as(&mut client, name, false).await;
        let (session, mut daemon) = daemon_pair("s-idle");
        client.runtime.install_session_bridge(&session);
        offer_models(&session, 1).await;
        client
            .runtime
            .sessions
            .lock()
            .await
            .insert("s-idle".to_owned(), Arc::new(session));
        let child = |event: Value| {
            json!({
                "type": "notification",
                "from_session": "background_task",
                "from_name": "Reader",
                "notification_type": {"kind": "message", "scope": "task_event", "tldr": "job1"},
                "message": event.to_string(),
            })
        };

        client.send(prompt(json!(1), "s-idle")).await;
        let message = daemon.recv_type("message").await;
        client
            .send(json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": "s-idle"}}))
            .await;
        daemon.recv_type("cancel").await;
        // Emit `TurnStopped` and the child's updates back to back before the
        // prompt reads its answer so they can already be buffered in the
        // foreground channel when `EventStream::release` drains the tail.
        daemon
            .emit(json!({"type": "turn_stopped", "reason": "interrupted", "message": "cancelled"}))
            .await;
        daemon
            .emit(child(json!({"kind": "started", "prompt": "look", "background": true})))
            .await;
        daemon
            .emit(child(json!({"kind": "ended", "state": "cancelled", "result": ""})))
            .await;
        let (during_prompt, answer) = client.recv_response(json!(1)).await;
        assert_eq!(answer["result"]["stopReason"], "cancelled");

        daemon.emit(json!({"type": "done", "id": message["id"]})).await;
        // A later turn that no prompt of this client started.
        for text in ["first reply", "second reply"] {
            daemon.emit(json!({"type": "text_delta", "text": text})).await;
            daemon.emit(json!({"type": "message_end"})).await;
        }

        if shown {
            let mut updates: Vec<Value> = during_prompt
                .into_iter()
                .filter_map(|frame| frame.get("params").and_then(|p| p.get("update")).cloned())
                .collect();
            while updates.len() < 5 {
                updates.push(client.recv().await["params"]["update"].clone());
            }
            let kinds: Vec<_> = updates.iter().map(|update| update["sessionUpdate"].as_str()).collect();
            assert_eq!(
                kinds,
                [
                    Some("subagent_spawned"),
                    Some("subagent_state_update"),
                    Some("notice"),
                    Some("agent_message_chunk"),
                    Some("agent_message_chunk"),
                ]
            );
            assert_eq!(updates[3]["content"]["text"], "first reply");
            assert_ne!(updates[3]["messageId"], updates[4]["messageId"]);
        } else {
            assert!(
                tokio::time::timeout(Duration::from_millis(300), client.recv())
                    .await
                    .is_err(),
                "another client keeps its frames"
            );
        }
        client.close_stdin().await;
    }
}
