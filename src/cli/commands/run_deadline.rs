use std::fmt;
use std::io::{self, IsTerminal as _, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Result;

use super::run_jobs::JobReport;

const CANCEL_GRACE: Duration = Duration::from_secs(1);

pub(in crate::cli) fn parse_run_duration(raw: &str) -> Result<Duration, &'static str> {
    let invalid = "expected a positive, representable duration in seconds";
    let seconds = raw.parse::<f64>().map_err(|_| invalid)?;
    let duration = Duration::try_from_secs_f64(seconds).map_err(|_| invalid)?;
    if duration.is_zero() || std::time::Instant::now().checked_add(duration).is_none() {
        return Err(invalid);
    }
    Ok(duration)
}

/// A positive, finite US dollar amount for `run --warn-cost` and `--max-cost`.
pub(in crate::cli) fn parse_run_cost(raw: &str) -> Result<f64, &'static str> {
    match raw.parse::<f64>() {
        Ok(usd) if usd.is_finite() && usd > 0.0 => Ok(usd),
        _ => Err("expected a positive amount in US dollars"),
    }
}

#[derive(Debug)]
pub(in crate::cli) struct RunDeadlineExceeded(Duration);

impl fmt::Display for RunDeadlineExceeded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "run exceeded its --max-time limit ({:?})", self.0)
    }
}

impl std::error::Error for RunDeadlineExceeded {}

impl RunDeadlineExceeded {
    pub(super) fn report(
        &self,
        session_id: &str,
        json: bool,
        ndjson: bool,
        background_jobs: Option<&[JobReport]>,
    ) -> io::Result<()> {
        if json || ndjson {
            let mut report = serde_json::json!({
                "type": "error",
                "code": "deadline_exceeded",
                "session_id": session_id,
                "message": self.to_string(),
                "max_time_seconds": self.0.as_secs_f64(),
            });
            if let Some(jobs) = background_jobs {
                report["background_jobs"] = serde_json::json!(jobs);
            }
            writeln!(io::stdout().lock(), "{report}")
        } else {
            end_open_line()?;
            writeln!(io::stderr().lock(), "{self}")
        }
    }
}

#[derive(Debug)]
pub(in crate::cli) struct RunInterrupted(&'static str);

impl fmt::Display for RunInterrupted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "run interrupted by {}", self.0)
    }
}

impl std::error::Error for RunInterrupted {}

impl RunInterrupted {
    /// Resolves with the signal that asks this process to end.
    pub(in crate::cli) async fn wait() -> Self {
        Self(horon_agent_platform::signal::wait_for_termination().await)
    }

    pub(in crate::cli) fn exit_code(&self) -> i32 {
        match self.0 {
            "SIGTERM" => 143,
            "SIGHUP" => 129,
            _ => 130,
        }
    }

    pub(super) fn report(&self, session_id: &str, json: bool, ndjson: bool) -> io::Result<()> {
        if json || ndjson {
            let report = serde_json::json!({
                "type": "error",
                "code": "interrupted",
                "signal": self.0,
                "session_id": session_id,
                "message": self.to_string(),
            });
            writeln!(io::stdout().lock(), "{report}")
        } else {
            end_open_line()?;
            writeln!(io::stderr().lock(), "{self}")
        }
    }
}

/// The answer that was cut off may not have ended its line.
fn end_open_line() -> io::Result<()> {
    if io::stdout().is_terminal() && io::stderr().is_terminal() {
        writeln!(io::stdout().lock())?;
    }
    Ok(())
}

pub(super) async fn run_with_limits<T>(
    duration: Option<Duration>,
    watch_process_signals: bool,
    elapsed: &AtomicBool,
    cancel: impl FnOnce(),
    run: impl Future<Output = Result<T>>,
) -> Result<T> {
    let mut run = std::pin::pin!(run);
    let abort: anyhow::Error = tokio::select! {
        biased;
        interrupted = RunInterrupted::wait(), if watch_process_signals => interrupted.into(),
        result = async {
            match duration {
                Some(duration) => tokio::time::timeout(duration, &mut run)
                    .await
                    .map_err(|_| RunDeadlineExceeded(duration)),
                None => Ok((&mut run).await),
            }
        } => match result {
            Ok(result) => return result,
            Err(error) => error.into(),
        },
    };
    elapsed.store(true, Ordering::Relaxed);
    cancel();
    // A provider or tool that ignores cancellation cannot delay the CLI past
    // this grace period. Dropping the future releases its stream and guards.
    drop(tokio::time::timeout(CANCEL_GRACE, run).await);
    Err(abort)
}
