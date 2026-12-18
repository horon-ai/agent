//! Host resource facts and the parsers that turn raw operating-system output
//! into them.
//!
//! The readers differ per platform (a `/proc` file, a `sysctl` key, a Win32
//! call), but the shapes they produce are one type and every text format is
//! parsed here, where it can be tested with a recorded sample on any operating
//! system. A fact an operating system cannot measure at all is named in
//! [`PlatformResources::unavailable`], so a report can say "unavailable on this
//! platform" instead of leaving a null that reads like a broken probe.

/// Host resource facts as one operating system can report them.
///
/// Every field is `None` when the value is absent or could not be read. The
/// difference between "this platform cannot measure it" and "the read failed"
/// is carried by [`unavailable`](Self::unavailable): a fact named there is not
/// measurable here, and a fact absent from it but `None` is a failed read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlatformResources {
    /// Physical memory installed, in mebibytes.
    pub memory_total_mb: Option<u64>,
    /// Memory the operating system could hand to a new allocation, in
    /// mebibytes. Each platform's own notion of "available", not free memory.
    pub memory_available_mb: Option<u64>,
    /// Swap or page file size, in mebibytes.
    pub swap_total_mb: Option<u64>,
    /// Unused swap or page file, in mebibytes.
    pub swap_free_mb: Option<u64>,
    /// One-minute load average.
    pub load_one: Option<f64>,
    /// Logical processors the operating system schedules on.
    pub cpu_count: Option<usize>,
    /// Battery charge, as the percentage the platform reports.
    pub battery_percent: Option<u8>,
    /// Battery state in the platform's own wording (`Charging`, `Discharging`,
    /// `AC attached`, and so on).
    pub battery_status: Option<String>,
    /// Space available on the filesystem holding a path, in gibibytes.
    pub disk_available_gb: Option<f64>,
    /// Facts this operating system cannot measure at all, by field name.
    pub unavailable: Vec<&'static str>,
}

/// A number in the platform's own text, or `None` when the text is not one.
///
/// Every reader here reports an unreadable value as absent instead of
/// panicking: a resource probe that aborts is worse than one that says less.
fn parse_number<T: std::str::FromStr>(text: &str) -> Option<T> {
    let Ok(value) = text.trim().parse::<T>() else {
        return None;
    };
    Some(value)
}

/// Logical processors the operating system schedules on.
///
/// `available_parallelism` reports the CPU quota a container is limited to
/// where the platform enforces one, which is the count work can actually use.
pub fn cpu_count() -> Option<usize> {
    match std::thread::available_parallelism() {
        Ok(value) => Some(value.get()),
        Err(_) => None,
    }
}

/// A `/proc/meminfo` figure: the value is in kibibytes.
fn meminfo_kb(rest: &str) -> Option<u64> {
    rest.split_whitespace().next().and_then(parse_number)
}

/// Memory and swap figures from a `/proc/meminfo` body, in mebibytes.
///
/// Returns `(total, available, swap_total, swap_free)`. Lines the platform does
/// not carry stay `None`.
pub fn parse_meminfo(contents: &str) -> (Option<u64>, Option<u64>, Option<u64>, Option<u64>) {
    let mut total_kb = None;
    let mut available_kb = None;
    let mut swap_total_kb = None;
    let mut swap_free_kb = None;
    for line in contents.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = meminfo_kb(rest);
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            available_kb = meminfo_kb(rest);
        } else if let Some(rest) = line.strip_prefix("SwapTotal:") {
            swap_total_kb = meminfo_kb(rest);
        } else if let Some(rest) = line.strip_prefix("SwapFree:") {
            swap_free_kb = meminfo_kb(rest);
        }
    }
    (
        total_kb.map(|kb| kb / 1024),
        available_kb.map(|kb| kb / 1024),
        swap_total_kb.map(|kb| kb / 1024),
        swap_free_kb.map(|kb| kb / 1024),
    )
}

/// One-minute load average from a `/proc/loadavg` body.
pub fn parse_loadavg(contents: &str) -> Option<f64> {
    contents.split_whitespace().next().and_then(parse_number)
}

/// Charge and state from a `/sys/class/power_supply/BAT*/` pair.
///
/// `capacity` is the percentage file's contents and `status` the state file's,
/// both trimmed by the caller. A charge outside 0–100 is rejected rather than
/// clamped, because a bogus figure is worse than a missing one.
pub fn parse_power_supply(capacity: &str, status: &str) -> (Option<u8>, Option<String>) {
    let percent = parse_number::<u8>(capacity).filter(|percent| *percent <= 100);
    let status = status.trim();
    let status = if status.is_empty() {
        None
    } else {
        Some(status.to_string())
    };
    (percent, status)
}

/// macOS memory totals from `hw.memsize` and the `vm_statistics64` page counts.
///
/// Returns `(total_mb, available_mb)`. `available` follows the macOS
/// definition of memory the system can hand out without swapping: free,
/// inactive and speculative pages, which is what `vm_stat` labels as reclaimable
/// once the file cache behind the inactive pages is dropped.
pub fn macos_memory(
    total_bytes: u64,
    page_size: u64,
    free_pages: u64,
    inactive_pages: u64,
    speculative_pages: u64,
) -> (Option<u64>, Option<u64>) {
    const MB: u64 = 1024 * 1024;
    if total_bytes == 0 || page_size == 0 {
        return (None, None);
    }
    let total_mb = total_bytes / MB;
    let available_pages = free_pages
        .saturating_add(inactive_pages)
        .saturating_add(speculative_pages);
    let available_mb = available_pages.saturating_mul(page_size) / MB;
    // A reading larger than the installed memory is a torn read across two
    // syscalls, not a measurement, so it is dropped rather than reported.
    if available_mb > total_mb {
        (Some(total_mb), None)
    } else {
        (Some(total_mb), Some(available_mb))
    }
}

/// Swap totals from the macOS `vm.swapusage` counter, in mebibytes.
pub fn macos_swap(total_bytes: u64, avail_bytes: u64) -> (Option<u64>, Option<u64>) {
    const MB: u64 = 1024 * 1024;
    let total = total_bytes / MB;
    let free = avail_bytes / MB;
    if total == 0 {
        (None, None)
    } else {
        (Some(total), Some(free.min(total)))
    }
}

/// Charge and state from one `pmset -g batt` line.
///
/// The line reads like ` -InternalBattery-0 (id=25231459)\t80%; AC attached;
/// not charging present: true`. A machine with no battery prints
/// `Now drawing from 'AC Power'` and no battery line at all, which yields
/// `(None, None)`: an absent battery, not a failed read.
pub fn parse_pmset_battery(line: &str) -> (Option<u8>, Option<String>) {
    let Some((before, after)) = line.split_once('%') else {
        return (None, None);
    };
    // The digits sit immediately before the sign.
    let digits: String = before
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let percent = parse_number::<u8>(&digits).filter(|percent| *percent <= 100);
    // `80%; AC attached; not charging present: true` -> `AC attached; not charging`.
    let status = after
        .split_once(';')
        .map(|(_, rest)| rest)
        .unwrap_or(after)
        .split("present:")
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches(';')
        .trim();
    let status = if status.is_empty() {
        None
    } else {
        Some(status.to_string())
    };
    (percent, status)
}

/// Swap figures from `GlobalMemoryStatusEx`, in mebibytes.
///
/// Windows reports a commit limit that includes physical memory, so the page
/// file's own size is the part of the page-file total beyond RAM; the same
/// subtraction gives its free space. A machine with no page file yields
/// `(None, None)`.
pub fn windows_swap(
    total_page_file: u64,
    avail_page_file: u64,
    total_phys: u64,
    avail_phys: u64,
) -> (Option<u64>, Option<u64>) {
    const MB: u64 = 1024 * 1024;
    let total = total_page_file.saturating_sub(total_phys);
    if total == 0 {
        return (None, None);
    }
    let free = avail_page_file.saturating_sub(avail_phys).min(total);
    (Some(total / MB), Some(free / MB))
}

/// Charge and state from `SYSTEM_POWER_STATUS`.
///
/// `battery_life_percent` is 255 when the battery state is unknown and
/// `battery_flag` carries `1` for charging and `8` for no battery installed;
/// both come straight from the API's documented values.
pub fn windows_battery(ac_line_status: u8, battery_flag: u8, battery_life_percent: u8) -> (Option<u8>, Option<String>) {
    const BATTERY_FLAG_CHARGING: u8 = 1;
    const BATTERY_FLAG_NO_BATTERY: u8 = 8;
    const AC_LINE_ONLINE: u8 = 1;
    if battery_flag & BATTERY_FLAG_NO_BATTERY != 0 || battery_life_percent == 255 {
        return (None, None);
    }
    let percent = (battery_life_percent <= 100).then_some(battery_life_percent);
    let status = if battery_flag & BATTERY_FLAG_CHARGING != 0 {
        "Charging"
    } else if ac_line_status == AC_LINE_ONLINE {
        "AC attached"
    } else {
        "Discharging"
    };
    (percent, Some(status.to_string()))
}

/// The share of processor time that was not idle, from two `GetSystemTimes`
/// samples.
///
/// Windows has no load average, so the equivalent this platform can measure is
/// the busy share of processor time over a sampling window. `kernel` includes
/// idle time, which is why idle is subtracted from it rather than added.
pub fn windows_busy_share(idle: u64, kernel: u64, user: u64) -> Option<f64> {
    let total = kernel.saturating_add(user);
    if total == 0 {
        return None;
    }
    let idle = idle.min(total);
    Some((total - idle) as f64 / total as f64)
}

/// The load figure Windows reports: the busy share scaled to the processor
/// count, which is the same unit as a Unix load average (runnable work).
pub fn windows_load_equivalent(busy_share: f64, cpu_count: usize) -> f64 {
    busy_share.clamp(0.0, 1.0) * cpu_count as f64
}

/// Bytes to gibibytes for the disk figure.
pub fn bytes_to_gib(bytes: u64) -> f64 {
    bytes as f64 / 1024.0 / 1024.0 / 1024.0
}

/// Whether a name is one of the facts [`PlatformResources`] reports.
pub fn fact_is_reported(name: &str) -> bool {
    const FACTS: [&str; 9] = [
        "memory_total_mb",
        "memory_available_mb",
        "swap_total_mb",
        "swap_free_mb",
        "load_one",
        "battery_percent",
        "battery_status",
        "disk_available_gb",
        "cpu_count",
    ];
    FACTS.contains(&name)
}
