//! Status line data and animation state.

use super::App;
use crate::statusline::{StatusData, UsageSnapshot};

impl App {
    /// The one-line status: what we are attached to and what it is doing.
    pub fn status_line(&self) -> String {
        self.status_parts().join(&format!(" {} ", self.symbols.separator))
    }

    /// The status line's parts, for a renderer that chooses its own separator
    /// and colours.
    pub fn status_parts(&self) -> Vec<String> {
        let mut parts = vec![self.description.clone()];
        if let Some(model) = &self.model {
            parts.push(model.clone());
        }
        if let Some(provider) = &self.provider {
            parts.push(provider.clone());
        }
        let state = if self.disconnected {
            "disconnected"
        } else if self.pending_turn {
            "running"
        } else {
            self.session_status.as_deref().unwrap_or("idle")
        };
        parts.push(state.to_string());
        parts
    }

    /// The state the status-line segments read.
    ///
    /// The clock is left empty here: the renderer fills it once per frame, so
    /// the app state never holds a time that goes stale.
    pub fn status_data(&self) -> StatusData<'_> {
        StatusData {
            spinner: self.spinner_glyph(),
            provider: self.provider.as_deref(),
            model: self.model.as_deref(),
            // The level the reader last chose shows at once, before the daemon
            // confirms it or a running turn lets it through: the key's effect
            // is what the line reports.
            effort: self
                .effort_after_turn
                .as_deref()
                .or(self.effort_requested.as_deref())
                .or(self.reasoning_effort.as_deref()),
            session_id: self.session_id.as_deref(),
            pending_turn: self.pending_turn,
            disconnected: self.disconnected,
            session_status: self.session_status.as_deref(),
            prompt: self.prompt_label(),
            cwd: self.cwd.as_deref(),
            home: self.home.as_deref(),
            tokens: self.tokens,
            tps: self.throughput.per_second(),
            capacity: self.capacity,
            usage: self.usage,
            cost: self.cost,
            resources: self.resources.text(),
            now: None,
            elapsed_ms: None,
            branch: None,
            language: self.language,
        }
    }

    /// Fold one usage report into the state the status line reads.
    ///
    /// The window and the estimate replace what was there, including with
    /// `None`: a report that names no window or no price is saying the daemon
    /// knows neither for the route in force, and an old figure would describe a
    /// model the client already left. The totals replace the running sum the
    /// token-usage events maintain whenever the report has any, because that
    /// report is the daemon's own accounting of the same calls; a report with
    /// none keeps the sum, since it is the newer of the two readings.
    pub fn usage(&mut self, snapshot: UsageSnapshot) {
        self.capacity = snapshot.context_window;
        self.cost = snapshot.cost;
        if snapshot.totals.is_some() {
            self.usage = snapshot.totals;
        }
    }

    /// Whether the screen animates on its own right now.
    ///
    /// Only a `full` preset draws a moving spinner: `reduced` leaves one still
    /// mark and `static` none. It turns for a turn in flight (not while a prompt
    /// is parked or the connection is lost), for the banner while the bridge
    /// redials, for a list still loading its rows, and for a side question
    /// still being answered; nothing else gives the loop a reason to add frames.
    pub fn animating(&self) -> bool {
        self.motion.turns()
            && (self.spinner_glyph().is_some()
                || (self.reconnecting && self.banner.is_some())
                || self.picker.as_ref().is_some_and(|picker| picker.is_loading())
                || self
                    .side
                    .as_ref()
                    .is_some_and(|side| !side.is_done() && side.failure().is_none()))
    }

    /// Whether the frame loop has to look for something by itself: the next
    /// spinner frame, or a result that does not wake it.
    pub(crate) fn is_watching(&self) -> bool {
        self.animating()
            || self.voice.phase() != crate::voice::Phase::Idle
            || self.voice.live.phase().is_active()
            || self.replay_plays()
            || crate::commands::shell::is_running()
            || crate::commands::update::is_running()
    }

    /// The spinner glyph the status segment draws, if any.
    ///
    /// Only a turn in flight animates, and only while the preset allows it: a
    /// prompt or a lost connection already says more than a turning mark, and
    /// `reduced` freezes on the first frame while `static` draws none.
    fn spinner_glyph(&self) -> Option<&'static str> {
        if !self.pending_turn || self.disconnected || self.prompt.is_some() || !self.running {
            return None;
        }
        self.motion.glyph(self.symbols, self.motion_frame)
    }

    /// Mark a turn started by another attached client or background wake as
    /// active here so `Esc` cancels, typed text steers, and `=>` queues instead
    /// of colliding with the running turn.
    pub(super) fn note_remote_turn_for_event(&mut self, event: &horon_agent_sdk::api::ApiEvent) {
        let session_id = match event {
            horon_agent_sdk::api::ApiEvent::TextDelta { session_id, .. }
            | horon_agent_sdk::api::ApiEvent::ReasoningDelta { session_id, .. }
            | horon_agent_sdk::api::ApiEvent::ToolStart { session_id, .. }
            | horon_agent_sdk::api::ApiEvent::ToolExec { session_id, .. } => session_id.as_str(),
            _ => return,
        };
        if self.session_id.as_deref().is_some_and(|current| current != session_id) {
            return;
        }
        if !self.pending_turn {
            self.pending_turn = true;
            self.transcript.begin_turn();
            self.session_status = Some("generating".to_string());
        }
    }

    /// Close a finished turn, keeping `pending_turn` active when `message_pending`
    /// indicates a peer turn ended ahead of our own queued/in-flight message.
    pub(super) fn apply_turn_done(&mut self, pending_soft_interrupts: Option<u32>, message_pending: bool) {
        if message_pending {
            self.transcript.text_done();
            self.transcript.end_running_tools(false);
            self.transcript.end_turn();
            self.pending_turn = true;
            self.session_status = Some("generating".to_string());
            self.transcript.begin_turn();
            return;
        }
        self.stopped_warning = None;
        self.transcript.text_done();
        self.transcript.end_running_tools(false);
        self.pending_turn = false;
        self.resend_held = false;
        // TurnDone also closes interrupted and failed turns. Preserve
        // the preceding TurnStopped so neither triggers a success alert.
        self.outcome.get_or_insert(crate::progress::Outcome::Done);
        self.session_status = Some("idle".to_string());
        // An approval outlives the turn that asked for it: the request
        // stays queued in the daemon (with its own deadline) and the
        // recorded answer is what the model's retry reads, so dropping
        // the prompt here would throw away the only way to answer it. A
        // question does not: the `ask` tool stops waiting when the turn
        // it belongs to ends.
        self.withdraw_asks("the turn ended");
        // Every steer of this client the turn did not settle is taken
        // back now and sent again or returned to the editor, so none
        // waits for an unrelated turn (`app::steering`).
        let unread = self.sweep_steers();
        // The turn ended before it reached everything the daemon was
        // still holding for the session. The count is a number of queue
        // items: a background result or another client's interrupt is
        // one too. This client's own steers are being taken back, so
        // only what is left beyond them earns the notice, which names
        // neither a number nor a key — only that the next turn carries
        // the rest.
        if let Some(count) = pending_soft_interrupts
            && usize::try_from(count).unwrap_or(usize::MAX) > unread
        {
            self.transcript
                .push_notice("the turn ended before reading everything sent into it; the next turn carries the rest");
        }
        // Last, so the footer sits under everything the turn produced
        // and is not pushed above a notice that arrives with the end.
        self.transcript.end_turn();
    }

    /// Apply a `SessionStatus` event from the daemon, aligning `pending_turn`.
    pub(super) fn apply_session_status_event(&mut self, session_id: &str, status: &str) {
        if self.session_id.as_deref().is_some_and(|current| current != session_id) {
            return;
        }
        self.session_id = Some(session_id.to_string());
        // `cancelled` restates the turn that just stopped; the session itself
        // is idle, so the line must not keep saying `cancelled`.
        self.session_status = Some(if status == "cancelled" {
            "idle".to_string()
        } else {
            status.to_string()
        });
        if is_running_session_status(status) {
            if !self.pending_turn {
                self.pending_turn = true;
                self.transcript.begin_turn();
            }
        } else if status == "cancelled" || (status == "idle" && self.in_flight.is_none()) {
            self.pending_turn = false;
        }
    }
}

/// Whether a daemon session status string means a turn is currently running.
pub(crate) fn is_running_session_status(status: &str) -> bool {
    matches!(status, "running" | "generating")
}

#[cfg(test)]
mod tests {
    use super::super::{Action, App};
    use horon_agent_sdk::api::ApiEvent;

    fn test_app() -> App {
        let (_tx, rx) = std::sync::mpsc::channel();
        App::new(String::new(), rx)
    }

    #[test]
    fn peer_client_turn_sets_pending_turn_and_tool_done_dismisses_answered_ask() {
        let mut app = test_app();
        app.session_id = Some("s-dual".into());

        // Another attached client starts a turn: streaming events activate pending_turn
        // so Esc cancels and `=>` queues instead of colliding with Action::Send.
        app.apply_event(&ApiEvent::TextDelta {
            session_id: "s-dual".into(),
            text: "다른 클라이언트가 시작한 한글 스트림".into(),
            message_id: None,
        });
        assert!(app.pending_turn);
        assert_eq!(app.session_status.as_deref(), Some("generating"));
        assert_eq!(
            app.submit("=> 다음 대기 프롬프트"),
            None,
            "follow-up shorthand during peer turn must queue instead of sending immediately"
        );
        assert_eq!(app.queue.len(), 1);
        assert_eq!(
            app.on_key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Esc,
                crossterm::event::KeyModifiers::NONE,
            )),
            Some(Action::Cancel),
            "Esc must cancel a peer-started running turn"
        );

        // An `ask` prompt answered on another client closes when ToolDone("ask") arrives.
        app.apply_event(&ApiEvent::AskRequested {
            session_id: "s-dual".into(),
            ask_id: "ask-1".into(),
            questions: vec![horon_agent_tool_types::AskQuestion {
                id: Some("q1".into()),
                question: "선택하세요".into(),
                header: Some("선택".into()),
                options: vec![horon_agent_tool_types::AskOption {
                    label: "가".into(),
                    description: None,
                }],
                recommended: Some(0),
                multi: false,
            }],
        });
        assert!(app.prompt.is_some());
        app.apply_event(&ApiEvent::ToolDone {
            session_id: "s-dual".into(),
            call_id: "call-ask-1".into(),
            name: "ask".into(),
            output: "Answered".into(),
            error: None,
            verdict: None,
        });
        assert!(app.prompt.is_none(), "answered ask prompt must close on peer clients");

        // Attaching mid-turn to a running session starts with pending_turn=true.
        app.attach_session(
            crate::sdk_bridge::AttachedSession {
                session_id: "s-running".into(),
                title: None,
                description: String::new(),
                status: "running".into(),
                model: Some("mock".into()),
                effort: None,
                history: Vec::new(),
            },
            false,
        );
        assert!(app.pending_turn);

        // Stale frames from another session must not overwrite session_id or flip pending_turn.
        app.apply_event(&ApiEvent::SessionStatus {
            session_id: "s-stale".into(),
            status: "idle".into(),
            pending_soft_interrupts: None,
        });
        assert_eq!(app.session_id.as_deref(), Some("s-running"));
        assert!(app.pending_turn);

        // Peer TurnDone with message_pending=true keeps pending_turn active so queued prompts wait for our own turn.
        app.submit("=> 내턴뒤에실행");
        assert_eq!(app.queue.len(), 1);
        app.apply_event(&ApiEvent::TurnDone {
            session_id: "s-running".into(),
            pending_soft_interrupts: None,
            message_pending: true,
        });
        assert!(app.pending_turn);
        assert_eq!(app.take_queued(), None);

        // Two queued asks: ToolDone("ask") dismisses only the oldest ask, preserving the second.
        for ask_id in ["ask-a", "ask-b"] {
            app.apply_event(&ApiEvent::AskRequested {
                session_id: "s-running".into(),
                ask_id: ask_id.into(),
                questions: vec![horon_agent_tool_types::AskQuestion {
                    id: Some("q1".into()),
                    question: "선택".into(),
                    header: None,
                    options: vec![horon_agent_tool_types::AskOption {
                        label: "가".into(),
                        description: None,
                    }],
                    recommended: Some(0),
                    multi: false,
                }],
            });
        }
        app.apply_event(&ApiEvent::ToolDone {
            session_id: "s-running".into(),
            call_id: "c-ask-a".into(),
            name: "ask".into(),
            output: "Answered".into(),
            error: None,
            verdict: None,
        });
        assert!(
            matches!(&app.prompt, Some(crate::prompts::Prompt::Ask(ask)) if ask.ask_id == "ask-b"),
            "second queued ask must remain open after first ask finishes"
        );

        // Answering ask-b locally while ask-c is queued behind it must not drop ask-c when ask-b's ToolDone arrives.
        app.apply_event(&ApiEvent::AskRequested {
            session_id: "s-running".into(),
            ask_id: "ask-c".into(),
            questions: vec![horon_agent_tool_types::AskQuestion {
                id: Some("q1".into()),
                question: "선택2".into(),
                header: None,
                options: vec![horon_agent_tool_types::AskOption {
                    label: "나".into(),
                    description: None,
                }],
                recommended: Some(0),
                multi: false,
            }],
        });
        assert!(matches!(
            app.on_key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Char('1'),
                crossterm::event::KeyModifiers::NONE,
            )),
            Some(Action::Ask { ref ask_id, .. }) if ask_id == "ask-b"
        ));
        app.apply_event(&ApiEvent::ToolDone {
            session_id: "s-running".into(),
            call_id: "c-ask-b".into(),
            name: "ask".into(),
            output: "Answered".into(),
            error: None,
            verdict: None,
        });
        assert!(
            matches!(&app.prompt, Some(crate::prompts::Prompt::Ask(ask)) if ask.ask_id == "ask-c"),
            "locally answered ask's ToolDone must not dismiss the next queued ask"
        );
    }

    #[test]
    fn tools_skills_and_links_pickers_sanitize_ansi_multiline_and_preview_full_korean_url() {
        let mut app = test_app();
        app.open_tools();
        app.show_tools(vec![horon_agent_sdk::api::SessionToolDefinition {
            name: "mcp_\x1b[31m위험\x1b[0m".into(),
            description: "첫째 줄 \x1b[32m초록\x1b[0m\n둘째 줄 설명".into(),
            parameters: serde_json::Map::new(),
        }]);
        let picker = app.picker.as_ref().expect("tools picker");
        let row = picker.selected_row().expect("tool row");
        assert_eq!(row.label, "mcp_위험");
        assert_eq!(row.preview, vec!["첫째 줄 초록", "둘째 줄 설명"]);

        app.open_skills();
        let broken = [("/s/x/SKILL.md".to_string(), "missing field `name`".to_string())];
        app.show_skills(
            vec![crate::sdk_bridge::SkillRow {
                name: "kr-skill".into(),
                description: "한글 \x1b[31m경고\x1b[0m 설명\n두번째 줄".into(),
                path: Some("/tmp/\x1b[33m경로\x1b[0m".into()),
                allowed_tools: vec!["bash\x07".into()],
            }],
            &broken,
        );
        let named = |item: &crate::transcript::Item| matches!(item, crate::transcript::Item::Warning(text) if text.contains("/s/x/SKILL.md"));
        assert!(app.transcript.items().iter().any(named), "the broken file is named");
        let skill_row = app
            .picker
            .as_ref()
            .expect("skills picker")
            .selected_row()
            .expect("skill row");
        assert_eq!(skill_row.detail, "한글 경고 설명");
        assert!(
            skill_row
                .preview
                .iter()
                .all(|line| !line.contains('\x1b') && !line.contains('\x07')),
            "skill preview must strip ANSI and control chars: {:?}",
            skill_row.preview
        );
        assert!(skill_row.preview.iter().any(|line| line == "두번째 줄"));

        // `/links` preview includes the full URL above the open hint so narrow panes show the target.
        app.transcript
            .text_delta(None, "링크: [위키](https://ko.wikipedia.org/wiki/대한민국)");
        app.transcript.text_done();
        app.open_links();
        let link_row = app
            .picker
            .as_ref()
            .expect("links picker")
            .selected_row()
            .expect("link row");
        assert!(
            link_row.preview.len() >= 2 && link_row.preview[0].starts_with("https://ko.wikipedia.org/wiki/"),
            "links preview must include full URL before hint: {:?}",
            link_row.preview
        );
    }

    #[test]
    fn failure_screen_keeps_active_korean_language_when_drawn() {
        use unicode_width::UnicodeWidthStr;

        let mut app = App::failure("cannot reach the harness: connection refused");
        app.language = horon_agent_tool_types::Language::Ko;
        app.commands.set_language(app.language);
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 12)).expect("terminal");
        terminal
            .draw(|frame| crate::layout::render(frame, &mut app))
            .expect("draw");
        let buf = terminal.backend().buffer();
        let screen: String = (0..12)
            .map(|y| {
                let mut line = String::new();
                let mut x = 0u16;
                while x < 60 {
                    let sym = buf[(x, y)].symbol();
                    line.push_str(sym);
                    let w = UnicodeWidthStr::width(sym).max(1);
                    x = x.saturating_add(u16::try_from(w).unwrap_or(1));
                }
                line
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            screen.contains("연결 끊김") && screen.contains("메시지를 보내 시작하세요"),
            "Korean failure screen reverted to English:\n{screen}"
        );
    }

    #[test]
    fn live_history_event_rewinds_transcript_and_preserves_draft_and_queue() {
        let mut app = test_app();
        app.session_id = Some("s-rewind".into());
        app.transcript.push_user("keep user");
        app.transcript.text_delta(None, "keep assistant");
        app.transcript.text_done();
        app.transcript.push_user("folded dead end");
        app.transcript.text_delta(None, "folded answer");
        app.transcript.text_done();
        app.pending_turn = true;
        app.input.set_text("unsent draft");
        app.submit("=> queued next");
        assert_eq!(app.queue.len(), 1);

        let msg = |role: &str, content: &str| horon_agent_sdk::HistoryMessage {
            role: role.into(),
            content: content.into(),
            answer: None,
            tool: None,
            message_id: None,
            response_stats: None,
        };
        app.apply_event(&ApiEvent::History {
            session_id: "s-rewind".into(),
            messages: vec![msg("user", "keep user"), msg("assistant", "keep assistant")],
            images: Vec::new(),
        });
        app.apply_event(&ApiEvent::TurnDone {
            session_id: "s-rewind".into(),
            pending_soft_interrupts: None,
            message_pending: false,
        });

        let texts: Vec<String> = app.transcript.items().iter().map(|item| format!("{item:?}")).collect();
        let joined = texts.join("\n");
        assert!(
            joined.contains("keep user") && joined.contains("keep assistant"),
            "{joined}"
        );
        assert!(
            !joined.contains("folded dead end") && !joined.contains("folded answer"),
            "folded messages must vanish immediately on live History push:\n{joined}"
        );
        assert_eq!(app.input.text(), "unsent draft");
        assert_eq!(app.queue.len(), 1);
        assert!(!app.pending_turn);

        let shown = app.transcript.items().len();
        app.apply_event(&ApiEvent::History {
            session_id: "s-rewind".into(),
            messages: Vec::new(),
            images: Vec::new(),
        });
        assert_eq!(
            app.transcript.items().len(),
            shown + 1,
            "a context cleared in another window adds a notice and keeps the conversation"
        );
    }
}
