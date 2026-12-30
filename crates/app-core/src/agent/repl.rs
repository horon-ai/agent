use super::*;
use crate::{terminal_eprintln as eprintln, terminal_println as println};
use horon_agent_tool_types::i18n::{AgentTextKey, agent_text, format_repl_error, format_repl_skill};
use std::io::{BufRead, Write};

pub(super) async fn run_repl(agent: &mut Agent) -> Result<()> {
    run_repl_with_io(agent, io::BufReader::new(io::stdin()), io::stdout()).await
}

/// Reads one line at a time on a blocking thread, so that a wake can start a turn
/// while the prompt waits for a line.
struct LineReader<R> {
    reader: Arc<std::sync::Mutex<R>>,
    /// A read that a wake interrupted: the next call goes on with it.
    pending: Option<tokio::task::JoinHandle<io::Result<Option<String>>>>,
}

impl<R: BufRead + Send + 'static> LineReader<R> {
    /// The next line, or `None` at the end of the input.
    async fn next(&mut self) -> Result<Option<String>> {
        let reader = &self.reader;
        let read = self.pending.get_or_insert_with(|| {
            let reader = Arc::clone(reader);
            tokio::task::spawn_blocking(move || {
                let mut line = String::new();
                let mut reader = reader.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                Ok((reader.read_line(&mut line)? > 0).then_some(line))
            })
        });
        let line = read.await;
        self.pending = None;
        Ok(line??)
    }
}

pub(super) async fn run_repl_with_io<R: BufRead + Send + 'static, W: Write>(
    agent: &mut Agent,
    reader: R,
    mut writer: W,
) -> Result<()> {
    let lang = crate::i18n::effective_language_for_session(agent.session_id());
    println!("{}", agent_text(lang, AgentTextKey::ReplBanner));
    println!("{}", agent_text(lang, AgentTextKey::ReplCommandsHint));

    // Show available skills
    let skills = agent.current_skills_snapshot();
    let skill_list = skills.list();
    if !skill_list.is_empty() {
        println!(
            "Available skills: {}",
            skill_list
                .iter()
                .map(|s| format!("/{}", s.name))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    println!();

    let mut wakes = ProcessWakes::start(agent, false);
    let mut lines = LineReader {
        reader: Arc::new(std::sync::Mutex::new(reader)),
        pending: None,
    };
    loop {
        // `clear` gives the agent a new queue.
        wakes.follow(agent);
        write!(writer, "> ")?;
        writer.flush()?;

        let line = tokio::select! {
            line = lines.next() => line?,
            wake = wakes.arrival() => {
                writeln!(writer)?;
                run_wake(agent, &wake).await;
                continue;
            }
        };
        let Some(input) = line else {
            writeln!(writer)?;
            // The input ended, as with a pipe, but what the agent waits for has not.
            while let Some(wake) = wakes.next().await {
                run_wake(agent, &wake).await;
            }
            break;
        };

        let input = input.trim();
        if input.is_empty() {
            continue;
        }

        let lang = crate::i18n::effective_language_for_session(agent.session_id());

        if input == "quit" || input == "exit" || input == "/quit" || input == "/exit" {
            break;
        }

        if input == "clear" || input == "/clear" {
            agent.clear();
            println!("{}", agent_text(lang, AgentTextKey::ReplCleared));
            continue;
        }

        if input == "/help" {
            println!("{}", agent_text(lang, AgentTextKey::ReplAvailableCommands));
            println!("{}", agent_text(lang, AgentTextKey::ReplHelpQuit));
            println!("{}", agent_text(lang, AgentTextKey::ReplHelpClear));
            println!("{}", agent_text(lang, AgentTextKey::ReplHelpLanguage));
            println!("{}", agent_text(lang, AgentTextKey::ReplHelpSkill));
            println!("{}", agent_text(lang, AgentTextKey::ReplHelpHelp));
            continue;
        }

        if input == "/language" || input.starts_with("/language ") {
            let args: Vec<String> = input
                .strip_prefix("/language")
                .unwrap_or("")
                .split_whitespace()
                .map(ToString::to_string)
                .collect();
            match crate::i18n::command_language(agent.session_id(), &args) {
                Ok((_, message)) => println!("{message}"),
                Err(err) => eprintln!("{}", format_repl_error(lang, &err.to_string())),
            }
            continue;
        }

        if input == "/memory" || input.starts_with("/memory ") {
            let args: Vec<String> = input
                .strip_prefix("/memory")
                .unwrap_or("")
                .split_whitespace()
                .map(ToString::to_string)
                .collect();
            match agent.handle_memory_command(&args).await {
                Ok((_, message)) => println!("{message}"),
                Err(err) => eprintln!("{}", format_repl_error(lang, &err.to_string())),
            }
            continue;
        }

        if input == "/timezone" || input.starts_with("/timezone ") || input == "/tz" || input.starts_with("/tz ") {
            let rest = input
                .strip_prefix("/timezone")
                .or_else(|| input.strip_prefix("/tz"))
                .unwrap_or("");
            let args: Vec<String> = rest.split_whitespace().map(ToString::to_string).collect();
            match crate::timezone::execute_command(agent.session_id(), &args) {
                Ok((_, message)) => println!("{message}"),
                Err(err) => eprintln!("{}", format_repl_error(lang, &err.to_string())),
            }
            continue;
        }

        // Check for skill invocation. Resolve against the registry (not
        // the bare tokenizer) so a `SKILL.md` `name:` field containing
        // spaces, e.g. "My Custom Skill", can still be matched: the
        // bare parse always stops at the first whitespace.
        if let Some(invocation) = skills.resolve_invocation(input) {
            if let Some(skill) = skills.get(invocation.name) {
                println!("{}", format_repl_skill(lang, &skill.name));
                println!("{}\n", skill.description);
                agent.set_active_skill(Some(invocation.name.to_string()));
                if let Some(prompt) = invocation.prompt {
                    agent.arm_effort_keywords(prompt);
                    if let Err(e) = agent.run_once(prompt).await {
                        eprintln!("\n{}\n", format_repl_error(lang, &e.to_string()));
                    }
                    println!();
                }
                continue;
            } else {
                println!("Unknown skill: /{}", invocation.name);
                println!(
                    "Available: {}",
                    skills
                        .list()
                        .iter()
                        .map(|s| format!("/{}", s.name))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                continue;
            }
        }

        agent.arm_effort_keywords(input);
        if let Err(e) = agent.run_once(input).await {
            eprintln!("\n{}\n", format_repl_error(lang, &e.to_string()));
        }

        println!();
    }

    // Extract memories from session before exiting
    agent.extract_session_memories().await;

    Ok(())
}

/// Run the turn a wake starts.
async fn run_wake(agent: &mut Agent, wake: &str) {
    if let Err(error) = agent.run_once(wake).await {
        let lang = crate::i18n::effective_language_for_session(agent.session_id());
        eprintln!("\n{}\n", format_repl_error(lang, &error.to_string()));
    }
    println!();
}

impl Agent {
    /// Explicit one-shot turn failure when the final provider turn did not reach
    /// a clean completion (either truncated at the output token limit or stopped
    /// by a runtime/loop guardrail).
    pub fn one_shot_incomplete_failure(&self) -> Option<String> {
        if self.turn_state.outcome() == Some(TurnOutcome::Aborted) {
            return None;
        }
        if let Some(notice) = self.cold().and_then(|c| c.last_guardrail_notice.as_deref()) {
            return Some(notice.to_string());
        }
        if self.turn_state.outcome() == Some(TurnOutcome::Length) {
            return Some(
                "Provider stopped early after hitting the output token limit (stop_reason: length).".to_string(),
            );
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{ProcessWakes, run_repl_with_io};
    use crate::agent::Agent;
    use crate::message::{Message, StreamEvent, ToolDefinition};
    use crate::provider::{EventStream, Provider};
    use crate::tool::Registry;
    use async_trait::async_trait;
    use futures::stream;
    use std::io::Cursor;
    use std::sync::Arc;

    struct DummyProvider;

    #[async_trait]
    impl Provider for DummyProvider {
        async fn complete(
            &self,
            _messages: &[Message],
            _tools: &[ToolDefinition],
            _system: &str,
            _resume_session_id: Option<&str>,
        ) -> anyhow::Result<EventStream> {
            Ok(Box::pin(stream::empty::<anyhow::Result<StreamEvent>>()))
        }

        fn name(&self) -> &'static str {
            "dummy"
        }

        fn fork(&self) -> Arc<dyn Provider> {
            Arc::new(Self)
        }
    }

    #[tokio::test]
    async fn repl_exits_cleanly_on_immediate_and_post_whitespace_eof() {
        let provider: Arc<dyn Provider> = Arc::new(DummyProvider);
        let registry = Registry::new(provider.clone()).await;
        let mut agent = Agent::for_memory_only_run(provider, registry);

        let mut out_empty = Vec::new();
        run_repl_with_io(&mut agent, Cursor::new(Vec::<u8>::new()), &mut out_empty)
            .await
            .expect("empty stdin EOF must exit cleanly");
        assert_eq!(String::from_utf8_lossy(&out_empty), "> \n");

        let mut out_blank = Vec::new();
        run_repl_with_io(&mut agent, Cursor::new(b"\n   \n".to_vec()), &mut out_blank)
            .await
            .expect("blank lines followed by EOF must exit cleanly");
        assert_eq!(String::from_utf8_lossy(&out_blank), "> > > \n");
    }

    /// Work with `wake` holds the process until it ends and brings its result;
    /// work without it does not, so a server left running cannot hang a run.
    #[tokio::test]
    async fn only_work_that_wakes_the_agent_is_waited_for() {
        use crate::background::{TaskResult, global};

        let provider: Arc<dyn Provider> = Arc::new(DummyProvider);
        let registry = Registry::new(provider.clone()).await;
        let agent = Agent::for_memory_only_run(provider, registry);
        let mut wakes = ProcessWakes::start(&agent, false);
        let session = agent.session_id();
        let server = global()
            .spawn_with_notify("test", None, session, true, false, |_| std::future::pending())
            .await
            .expect("start the server");
        let build = global()
            .spawn_with_notify("test", None, session, false, true, |_| async {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                Ok(TaskResult::completed(Some(0)))
            })
            .await
            .expect("start the build");

        let prompt = wakes.next().await.expect("the build wakes the agent");
        assert!(prompt.contains(&build.task_id), "{prompt}");
        assert_eq!(wakes.next().await, None, "one end wakes once, and a server never does");
        global().cancel(&server.task_id).await.expect("stop the server");
    }
}
