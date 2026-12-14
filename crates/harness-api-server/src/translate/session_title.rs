use super::{BridgeState, ErrorCode, Outbound, SimpleKind};
use serde_json::{Value, json};

impl BridgeState {
    pub(super) fn translate_title(&mut self, api_id: u64, request: &Value) -> Vec<Outbound> {
        let title = request["title"].as_str();
        let mut rename = if request["req"] == "set_initial_title" {
            if request["session_id"].as_str().is_none_or(str::is_empty) || title.is_none_or(|s| s.trim().is_empty()) {
                return Self::error_reply(api_id, ErrorCode::InvalidRequest, "session_id and title are required");
            }
            json!({"type": "set_initial_title"})
        } else {
            // Only a manual rename can omit the title to clear it.
            json!({"type": "rename_session"})
        };
        let id = self.legacy_id();
        self.pending_simple.push((id, api_id, SimpleKind::Ok));
        rename["id"] = json!(id);
        if let Some(title) = title {
            rename["title"] = json!(title);
        }
        vec![Outbound::Legacy(rename)]
    }
}
