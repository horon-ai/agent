use anyhow::Result;
use horon_agent_time::{Duration as TimeDelta, Timestamp};

use super::paths::{ambient_dir, queue_path, transcripts_dir};
use super::{AmbientCycleResult, AmbientState, AmbientStatus, ScheduleRequest, ScheduledItem, ScheduledQueue};
use crate::config::config;

// ---------------------------------------------------------------------------
// AmbientManager
// ---------------------------------------------------------------------------

pub struct AmbientManager {
    state: AmbientState,
    queue: ScheduledQueue,
}

impl AmbientManager {
    pub fn new() -> Result<Self> {
        // Ensure storage layout exists
        let _ = ambient_dir()?;
        let _ = transcripts_dir()?;

        let state = AmbientState::load()?;
        let queue = ScheduledQueue::load(queue_path()?);

        Ok(Self { state, queue })
    }

    pub fn is_enabled() -> bool {
        config().ambient.enabled
    }

    /// Earliest due time among ambient-targeted queue items.
    pub fn next_ambient_due(&self) -> Option<Timestamp> {
        self.queue
            .items()
            .iter()
            .filter(|item| !item.target.is_direct_delivery())
            .map(|item| item.scheduled_for)
            .min()
    }

    /// Whether at least one ambient-targeted queue item is due at `now`.
    pub fn has_ready_ambient_item(&self, now: Timestamp) -> bool {
        self.next_ambient_due().is_some_and(|due| due <= now)
    }

    /// Check whether it's time to run a cycle based on current state and queue.
    pub fn should_run(&self) -> bool {
        if !Self::is_enabled() {
            return false;
        }

        let now = Timestamp::now();
        match &self.state.status {
            AmbientStatus::Disabled | AmbientStatus::Paused { .. } => false,
            AmbientStatus::Running { .. } => false, // already running
            AmbientStatus::Idle => true,
            AmbientStatus::Scheduled { next_wake } => now >= *next_wake || self.has_ready_ambient_item(now),
        }
    }

    pub fn record_cycle_result(&mut self, result: AmbientCycleResult) -> Result<()> {
        self.state.record_cycle(&result);
        self.state.save()?;

        // If the cycle produced a schedule request, enqueue it
        if let Some(ref req) = result.next_schedule {
            self.schedule(req.clone())?;
        }

        Ok(())
    }

    /// Remove and return all ready scheduled items.
    pub fn take_ready_items(&mut self) -> Vec<ScheduledItem> {
        self.queue.pop_ready()
    }

    /// Remove and return only ready items targeted at ambient cycles, leaving
    /// direct-delivery reminders and future ambient items intact.
    pub fn take_ready_ambient_items(&mut self) -> Vec<ScheduledItem> {
        self.queue.take_ready_ambient_items()
    }

    /// Remove and return only ready items targeted at direct delivery into a
    /// specific resumed or spawned session.
    pub fn take_ready_direct_items(&mut self) -> Vec<ScheduledItem> {
        self.queue.take_ready_direct_items()
    }

    /// Add a schedule request to the queue. Returns the item ID.
    pub fn schedule(&mut self, request: ScheduleRequest) -> Result<String> {
        let id = format!("sched_{:08x}", rand::random::<u32>());
        let scheduled_for = request
            .wake_at
            .unwrap_or_else(|| Timestamp::now() + TimeDelta::minutes(request.wake_in_minutes.unwrap_or(30) as i64));

        let item = ScheduledItem {
            id: id.clone(),
            scheduled_for,
            context: request.context,
            priority: request.priority,
            target: request.target,
            created_by_session: request.created_by_session,
            created_at: Timestamp::now(),
            working_dir: request.working_dir,
            task_description: request.task_description,
            relevant_files: request.relevant_files,
            git_branch: request.git_branch,
            additional_context: request.additional_context,
            repeat: request.repeat,
        };

        self.queue.try_push(item)?;
        Ok(id)
    }

    /// Put back a task that was taken but not delivered, unless a loop was
    /// stopped meanwhile. It is due again after `delay` and keeps its run.
    pub(crate) fn postpone(&mut self, item: &ScheduledItem, delay: TimeDelta) -> Result<()> {
        // Its last run leaves nothing in the queue that could have been stopped.
        let last = item.after_delivery(Timestamp::now()).is_none();
        if self.queue.remove_by_id(&item.id)?.is_some() || last {
            self.queue.try_push(ScheduledItem {
                scheduled_for: Timestamp::now() + delay,
                ..item.clone()
            })?;
        }
        Ok(())
    }

    /// Cancel a queued scheduled item by ID.
    pub fn cancel_schedule(&mut self, id: &str) -> Result<Option<ScheduledItem>> {
        self.queue.remove_by_id(id)
    }

    pub fn state(&self) -> &AmbientState {
        &self.state
    }

    pub fn queue(&self) -> &ScheduledQueue {
        &self.queue
    }
}
