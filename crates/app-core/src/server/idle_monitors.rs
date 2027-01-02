//! Event-driven background monitors for the shared daemon.
//!
//! Moving these monitors off unconditional polling intervals keeps an idle
//! daemon at zero timer wakeups until a session starts streaming or a swarm
//! plan item enters a running state.

use super::{SwarmMember, SwarmState, refresh_swarm_task_staleness};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;
use tokio::sync::{Notify, RwLock};

static POWER_ACTIVITY: OnceLock<Notify> = OnceLock::new();
static SWARM_TASK_ACTIVITY: OnceLock<Notify> = OnceLock::new();
static POWER_INHIBITOR: OnceLock<StdMutex<Option<crate::power_inhibit::PowerInhibitor>>> = OnceLock::new();
static POWER_SHUTDOWN: AtomicBool = AtomicBool::new(false);

pub(super) fn notify_power_activity() {
    if let Some(notify) = POWER_ACTIVITY.get() {
        notify.notify_waiters();
    }
}

pub(super) fn notify_swarm_task_activity() {
    if let Some(notify) = SWARM_TASK_ACTIVITY.get() {
        notify.notify_waiters();
    }
}

pub(super) fn mark_item_running(item: &mut crate::plan::PlanItem) {
    item.status = "running".to_string();
    notify_swarm_task_activity();
}

pub(super) fn set_member_status(member: &mut SwarmMember, status: &str) {
    let changed = member.status != status && (status == "running" || member.status == "running");
    member.status = status.to_string();
    if changed {
        notify_power_activity();
    }
}

pub(super) fn spawn_swarm_task_staleness_monitor(swarm_state: SwarmState) {
    let swarm_task_notify = SWARM_TASK_ACTIVITY.get_or_init(Notify::new);
    tokio::spawn(async move {
        let sweep_period = crate::server::swarm::swarm_task_sweep_interval();
        loop {
            let notified = swarm_task_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let has_running = {
                let plans = swarm_state.plans.read().await;
                plans.values().any(|plan| {
                    plan.items
                        .iter()
                        .any(|item| matches!(item.status.as_str(), "running" | "running_stale"))
                })
            };
            if !has_running {
                notified.await;
                continue;
            }
            tokio::time::sleep(sweep_period).await;
            refresh_swarm_task_staleness(
                &swarm_state.members,
                &swarm_state.swarms_by_id,
                &swarm_state.plans,
                &swarm_state.coordinators,
            )
            .await;
        }
    });
}

/// Release and reap the active sleep-inhibitor child (`caffeinate` /
/// `systemd-inhibit`) synchronously before `std::process::exit` or `exec`.
pub(crate) fn shutdown_power_inhibitor() {
    POWER_SHUTDOWN.store(true, Ordering::Release);
    notify_power_activity();
    if let Some(cell) = POWER_INHIBITOR.get() {
        let mut guard = cell.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(mut inhibitor) = guard.take() {
            inhibitor.set_active(false);
        }
    }
}

/// Spawn the background loop that keeps the machine awake while any session is
/// actively streaming/processing.
pub(super) fn spawn_power_inhibitor(swarm_members: Arc<RwLock<HashMap<String, SwarmMember>>>) {
    const RECONCILE_INTERVAL: Duration = Duration::from_secs(5);

    let inhibitor = crate::power_inhibit::PowerInhibitor::new();
    if !inhibitor.is_available() {
        // Disabled via the legacy env escape hatch, or unsupported platform.
        crate::logging::info(
            "power_inhibit: unavailable (unsupported platform or HORON_AGENT_DISABLE_POWER_INHIBIT set); not monitoring",
        );
        return;
    }

    POWER_SHUTDOWN.store(false, Ordering::Release);
    let cell = POWER_INHIBITOR.get_or_init(|| StdMutex::new(None));
    *cell.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(inhibitor);

    crate::logging::info("power_inhibit: monitoring active sessions to prevent sleep while streaming");

    let activity = POWER_ACTIVITY.get_or_init(Notify::new);
    tokio::spawn(async move {
        let mut last_active: Option<bool> = None;
        loop {
            if POWER_SHUTDOWN.load(Ordering::Acquire) {
                return;
            }
            // Register before inspecting `swarm_members` so a turn starting
            // concurrently cannot leave the inhibitor parked idle.
            let notified = activity.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            let power = &crate::config::config().power;
            let enabled = power.prevent_sleep_while_streaming;

            let active = enabled && any_session_streaming(&swarm_members).await;
            if last_active != Some(active) {
                crate::logging::info(&format!(
                    "power_inhibit: {} (streaming sessions {})",
                    if active { "engaging" } else { "releasing" },
                    if active { "present" } else { "absent" },
                ));
                last_active = Some(active);
            }
            if let Some(cell) = POWER_INHIBITOR.get() {
                let mut guard = cell.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if POWER_SHUTDOWN.load(Ordering::Acquire) {
                    if let Some(mut held) = guard.take() {
                        held.set_active(false);
                    }
                    return;
                }
                if let Some(held) = guard.as_mut() {
                    held.set_active(active);
                } else {
                    return;
                }
            }

            if active {
                tokio::select! {
                    () = &mut notified => {}
                    () = tokio::time::sleep(RECONCILE_INTERVAL) => {}
                }
            } else {
                notified.await;
            }
        }
    });
}

async fn any_session_streaming(swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>) -> bool {
    let members = swarm_members.read().await;
    members.values().any(|member| member.status == "running")
}
