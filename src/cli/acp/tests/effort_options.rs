//! The reasoning effort option for model ids a gateway qualifies with a prefix.

use super::connection_core::*;
use super::*;

const CLAUDE: &[&str] = &["none", "low", "medium", "high", "xhigh", "max"];
const OPENAI: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh", "max"];

fn set_option(id: u64, config_id: &str, value: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"session/set_config_option",
        "params":{"sessionId":"s1","configId":config_id,"type":"id","value":value}})
}

/// The effort option's current value and choices, `None` when it is not offered.
fn effort_option(response: &Value) -> Option<(&str, Vec<&str>)> {
    let options = response["result"]["configOptions"]
        .as_array()
        .unwrap_or_else(|| panic!("no configOptions: {response}"));
    let option = options.iter().find(|option| option["category"] == "thought_level")?;
    Some((option["currentValue"].as_str()?, select_values(option)))
}

#[tokio::test]
async fn prefixed_models_offer_and_apply_reasoning_effort() {
    for version in [1, 2] {
        let mut client = start_client();
        if version == 2 {
            client.initialize_v2().await;
        } else {
            client
                .send(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":1}}))
                .await;
            assert_eq!(client.recv().await["result"]["protocolVersion"], 1);
        }
        let (session, mut daemon) = attach_bridged_session(&client, "s1").await;
        let models = ["group/claude-opus-5-6", "codex/gpt-6-sol", "qoder/auto"];
        *session.ui_state.lock().await = SessionUiState {
            provider_name: Some("local-gateway".to_string()),
            model: Some(models[0].to_string()),
            available_models: models.map(str::to_string).to_vec(),
            ..SessionUiState::default()
        };

        client.send(set_option(1, "reasoning_effort", "high")).await;
        let request = daemon.recv_type("set_reasoning_effort").await;
        assert_eq!(request["effort"], "high", "v{version}: {request}");
        daemon
            .emit(json!({"type":"reasoning_effort_changed","id":request["id"],"effort":"high"}))
            .await;
        let (_, response) = client.recv_response(json!(1)).await;
        assert_eq!(
            effort_option(&response),
            Some(("high", CLAUDE.to_vec())),
            "v{version}: {response}"
        );

        for (id, model, expected) in [
            (2, "codex/gpt-6-sol", Some(("high", OPENAI.to_vec()))),
            (3, "qoder/auto", None),
        ] {
            client.send(set_option(id, "model", model)).await;
            let request = daemon.recv_type("set_model").await;
            daemon
                .emit(json!({"type":"model_changed","id":request["id"],"model":model}))
                .await;
            let (_, response) = client.recv_response(json!(id)).await;
            assert_eq!(effort_option(&response), expected, "v{version} {model}: {response}");
        }
        client.close_stdin().await;
    }
}
