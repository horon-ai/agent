//! What a session takes from this process instead of from the daemon: the
//! model it was started with, and a new daemon connection after its first one
//! ended.
//!
//! A daemon that is reloaded, restarted or killed closes every connection, but
//! the stored session outlives it. A request that needs the daemon attaches the
//! session again, so the editor keeps the conversation it has open.

use super::lifecycle::{AttachMode, Attached, internal, set_session_approval_mode};
use super::v2::negotiate::AcpVersion;
use super::v2::state::Resumed;
use super::*;

impl AcpRuntime {
    /// Give a new session the `--model` and `--provider-profile` of this
    /// adapter: a daemon that was already running knows neither. Returns the
    /// session's History after a switch.
    pub(super) async fn select_launch_model(&self, session: &DaemonSession) -> Result<Option<Box<SessionHistory>>> {
        self.select_launch_model_for(
            session,
            &self.provider_choice,
            self.model.as_deref(),
            self.provider_profile.as_deref(),
        )
        .await
    }

    pub(super) async fn select_launch_model_for(
        &self,
        session: &DaemonSession,
        provider_choice: &ProviderChoice,
        model: Option<&str>,
        provider_profile: Option<&str>,
    ) -> Result<Option<Box<SessionHistory>>> {
        let spec =
            crate::cli::launch_overrides::session_model_spec(provider_choice, model, provider_profile, || Ok(None))?;
        let Some(spec) = spec else {
            return Ok(None);
        };
        apply_model(session, spec).await?;
        request_history(session).await.map(Some)
    }

    /// The session this connection holds, for a `session/load` or
    /// `session/resume`. One whose daemon connection has ended is let go, and
    /// the caller attaches it as if this connection never held it.
    pub(super) async fn held_session(&self, session_id: &str) -> Option<Arc<DaemonSession>> {
        let mut sessions = self.sessions.lock().await;
        if sessions.get(session_id)?.is_closed() {
            sessions.remove(session_id);
        }
        sessions.get(session_id).cloned()
    }

    /// The session a request runs on, attached again when its daemon connection
    /// has ended. `None` when it is not active on this connection.
    pub(super) async fn attached_session(
        &self,
        session_id: &str,
    ) -> std::result::Result<Option<Arc<DaemonSession>>, RpcError> {
        let held = self.sessions.lock().await.get(session_id).cloned();
        if !held.as_ref().is_some_and(|session| session.is_closed()) {
            return Ok(held);
        }
        // One request attaches; the ones behind it find the new session.
        let _one = self.reattaching.lock().await;
        let held = self.sessions.lock().await.get(session_id).cloned();
        let Some(ended) = held.as_ref().filter(|session| session.is_closed()) else {
            return Ok(held);
        };
        let Some(setup) = ended.setup() else {
            return Err(internal(
                "Failed to attach the session again",
                &anyhow::anyhow!(DAEMON_DISCONNECTED),
            ));
        };
        let mode = if self.spoken_version() == Some(AcpVersion::V2) {
            AttachMode::V2
        } else {
            AttachMode::V1 { replay: false }
        };
        let (Attached { session, v2 }, _) = self
            .attach_existing_session(session_id.to_string(), setup, mode, None)
            .await?;
        let approval = *ended.mode.lock().await;
        if approval != AcpMode::Default {
            *session.mode.lock().await = approval;
            set_session_approval_mode(&session, approval.approval_mode()).await;
        }
        let session = Arc::new(session);
        self.sessions
            .lock()
            .await
            .insert(session_id.to_string(), Arc::clone(&session));
        if let Some(attached) = v2 {
            let resumed = Resumed {
                updates: Vec::new(),
                position: v2::replay::resume_position_with_a2ui(&attached.messages, self.is_a2ui_negotiated()),
                snapshot: attached.snapshot,
                leftovers: attached.leftovers,
                background: self.background_work(&session).await,
            };
            self.synchronize_resumed(&session, resumed).await;
        }
        Ok(Some(session))
    }
}
