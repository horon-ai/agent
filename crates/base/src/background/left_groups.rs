//! Process groups left running by finished foreground commands (such as a
//! dev server started with `&` in `horon run` or `horon repl`).
//!
//! While any descendant stays in the group, the OS reserves its PGID. A light
//! watcher clears each entry as soon as the group finishes so long-lived REPL
//! sessions never retain stale PGIDs across PID reuse, and `pid <= 1` is always
//! rejected so signaling can never hit the agent's own process group or init.

use std::sync::{Arc, Mutex};
use std::time::Duration;

const REAP_POLL: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct LeftGroups {
    pids: Arc<Mutex<Vec<u32>>>,
}

/// Whether `pid` is a valid detached process group id with at least one living member.
pub(super) fn group_lives(pid: u32) -> bool {
    pid > 1
        && i32::try_from(pid).is_ok()
        && horon_agent_platform::process::process_groups_supported()
        && horon_agent_platform::signal_detached_process_group(pid, 0).is_ok()
}

impl LeftGroups {
    pub(super) fn leave(&self, pid: u32) {
        if !group_lives(pid) {
            return;
        }
        let added = {
            let mut left = self.pids.lock().unwrap_or_else(|error| error.into_inner());
            left.retain(|existing| group_lives(*existing));
            if left.contains(&pid) {
                false
            } else {
                left.push(pid);
                true
            }
        };
        if !added {
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let weak = Arc::downgrade(&self.pids);
            handle.spawn(async move {
                loop {
                    tokio::time::sleep(REAP_POLL).await;
                    let Some(pids) = weak.upgrade() else {
                        return;
                    };
                    if !group_lives(pid) {
                        let mut left = pids.lock().unwrap_or_else(|error| error.into_inner());
                        left.retain(|existing| *existing != pid);
                        return;
                    }
                    let still_tracked = pids.lock().unwrap_or_else(|error| error.into_inner()).contains(&pid);
                    if !still_tracked {
                        return;
                    }
                }
            });
        }
    }

    pub(super) fn remove(&self, pid: u32) {
        let mut left = self.pids.lock().unwrap_or_else(|error| error.into_inner());
        left.retain(|existing| *existing != pid);
    }

    pub(super) fn take_live(&self) -> Vec<u32> {
        let drained = std::mem::take(&mut *self.pids.lock().unwrap_or_else(|error| error.into_inner()));
        drained.into_iter().filter(|pid| group_lives(*pid)).collect()
    }
}
