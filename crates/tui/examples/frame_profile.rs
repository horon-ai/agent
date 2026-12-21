//! Profile what one drawn frame of the interactive client costs.
//!
//! `render_bench` times a transcript of plain streamed text. This example draws
//! the mix a working session has: Markdown answers with code blocks and tables,
//! finished, failed and running tool calls, an edit with a diff, Korean text,
//! and a turn still streaming. Each scenario draws the same frames through the
//! crossterm backend into memory, so it counts what the terminal would receive
//! as well as the time and the heap allocations a frame costs.
//!
//! `synchronized` is true when every frame of the stream scenario, as the terminal
//! receives it, starts with the begin and ends with the end of a synchronized
//! update (`ESC[?2026h` ... `ESC[?2026l`). `bytes_per_frame` leaves those 16 bytes
//! out: it counts what the frame draws.
//!
//! The counts are deterministic for a given build: the transcript is fixed, the
//! terminal is fixed in size and nothing reads the clock into the frame. The
//! timings are a local reference only; the repository proves performance in
//! the Actions benchmark.
//!
//! ```text
//! cargo run --release --locked -p horon-tui --example frame_profile -- --width 120 --height 40
//! ```
//!
//! The output is one JSON line:
//!
//! ```text
//! {"width":120,"height":40,"frames":200,"synchronized":false,
//!  "steady":{"allocs_per_frame":..,"bytes_per_frame":..,"p50_us":..,"p95_us":..},
//!  "stream":{..},"scroll":{..},"resize":{..}}
//! ```

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::RefCell;
use std::io::Write;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use horon_agent_sdk::api::ApiEvent;
use horon_tui::app::App;
use horon_tui::draw_synchronized;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::{Terminal, TerminalOptions, Viewport};

/// Counts every allocation, so a frame's heap cost is a number rather than a
/// guess. Deallocations are not counted: the question is how much work a
/// frame asks of the allocator, not how much it keeps.
struct Counting;

static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);

// SAFETY: every call is forwarded unchanged to the system allocator; the
// counter is a relaxed atomic that never touches the memory handed out.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the caller's contract for `alloc` is passed through as is.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System.alloc` above with this `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the caller's contract for `realloc` is passed through as is.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// Frames timed per scenario, after one frame that warms the caches.
const FRAMES: usize = 200;
/// Turns of conversation built before timing starts.
const TURNS: usize = 12;
/// The terminal the client refuses below, as `render` does.
const MIN_WIDTH: u16 = 20;
const MIN_HEIGHT: u16 = 6;
/// What a usage error prints before exiting with code 2.
const USAGE: &str = "usage: frame_profile [--width <20..=500>] [--height <6..=200>] [--frames <1..=10000>]";
/// The sequence a terminal is told a frame starts with when the client wraps
/// it in synchronized output.
const SYNC_BEGIN: &[u8] = b"\x1b[?2026h";
/// The sequence that ends a synchronized frame.
const SYNC_END: &[u8] = b"\x1b[?2026l";

type Screen = Terminal<CrosstermBackend<Tap>>;

/// The bytes the backend writes, shared with the profiler so each frame's
/// output can be read and cleared without reaching into the backend.
#[derive(Clone, Default)]
struct Tap(Rc<RefCell<Vec<u8>>>);

impl Write for Tap {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn main() -> ExitCode {
    let Some(args) = Args::parse(std::env::args().skip(1)) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match profile(&args) {
        Ok(line) => {
            println!("{line}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("frame_profile: {message}");
            ExitCode::FAILURE
        }
    }
}

/// The terminal size and the number of frames per scenario.
struct Args {
    width: u16,
    height: u16,
    frames: usize,
}

impl Args {
    fn parse(mut args: impl Iterator<Item = String>) -> Option<Self> {
        let mut parsed = Self {
            width: 120,
            height: 40,
            frames: FRAMES,
        };
        while let Some(flag) = args.next() {
            let value = args.next()?;
            match flag.as_str() {
                "--width" => parsed.width = value.parse().ok().filter(|w| (MIN_WIDTH..=500).contains(w))?,
                "--height" => parsed.height = value.parse().ok().filter(|h| (MIN_HEIGHT..=200).contains(h))?,
                "--frames" => parsed.frames = value.parse().ok().filter(|n| (1..=10_000).contains(n))?,
                _ => return None,
            }
        }
        Some(parsed)
    }
}

/// One scenario's measurements.
struct Measure {
    allocations: Vec<u64>,
    bytes: Vec<usize>,
    micros: Vec<u64>,
}

impl Measure {
    fn new(frames: usize) -> Self {
        Self {
            allocations: Vec::with_capacity(frames),
            bytes: Vec::with_capacity(frames),
            micros: Vec::with_capacity(frames),
        }
    }

    /// Draw one frame, recording what it cost.
    fn frame(&mut self, screen: &mut Screen, tap: &Tap, app: &mut App) -> Result<Vec<u8>, String> {
        tap.0.borrow_mut().clear();
        let before = ALLOCATIONS.load(Ordering::Relaxed);
        let start = Instant::now();
        draw_synchronized(screen, app).map_err(|error| error.to_string())?;
        let micros = u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX);
        let allocations = ALLOCATIONS.load(Ordering::Relaxed) - before;
        let written = std::mem::take(&mut *tap.0.borrow_mut());
        self.allocations.push(allocations);
        self.bytes.push(written.len() - bracket(&written));
        self.micros.push(micros);
        Ok(written)
    }

    fn json(&self) -> String {
        let frames = self.micros.len().max(1) as f64;
        let allocations = self.allocations.iter().sum::<u64>() as f64 / frames;
        let bytes = self.bytes.iter().sum::<usize>() as f64 / frames;
        let mut micros = self.micros.clone();
        micros.sort_unstable();
        format!(
            "{{\"allocs_per_frame\":{allocations:.1},\"bytes_per_frame\":{bytes:.1},\"p50_us\":{},\"p95_us\":{}}}",
            percentile(&micros, 50),
            percentile(&micros, 95)
        )
    }
}

/// Bytes of the synchronized-output bracket a frame carries, none when the frame
/// is not bracketed. The bracket is checked (`synchronized`) and not counted, so
/// `bytes_per_frame` is what the frame draws and compares with a run made before
/// the client bracketed its frames.
fn bracket(frame: &[u8]) -> usize {
    if frame.starts_with(SYNC_BEGIN) && frame.ends_with(SYNC_END) && frame.len() >= SYNC_BEGIN.len() + SYNC_END.len() {
        SYNC_BEGIN.len() + SYNC_END.len()
    } else {
        0
    }
}

fn percentile(sorted: &[u64], percent: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let index = (sorted.len() * percent / 100).min(sorted.len() - 1);
    sorted[index]
}

fn screen(width: u16, height: u16, tap: &Tap) -> Result<Screen, String> {
    Terminal::with_options(
        CrosstermBackend::new(tap.clone()),
        TerminalOptions {
            viewport: Viewport::Fixed(Rect::new(0, 0, width, height)),
        },
    )
    .map_err(|error| error.to_string())
}

fn profile(args: &Args) -> Result<String, String> {
    let mut app = session();
    let tap = Tap::default();
    let mut screen = screen(args.width, args.height, &tap)?;
    let mut steady = Measure::new(args.frames);
    // One frame warms every cache and paints the whole screen; the frames
    // after it are what an idle redraw costs.
    steady.frame(&mut screen, &tap, &mut app)?;
    steady = Measure::new(args.frames);
    for _ in 0..args.frames {
        steady.frame(&mut screen, &tap, &mut app)?;
    }

    let mut stream = Measure::new(args.frames);
    let mut synchronized = true;
    for index in 0..args.frames {
        app.apply_event(&ApiEvent::TextDelta {
            session_id: "profile".to_string(),
            text: delta(index),
            message_id: Some("profile-answer".to_string()),
        });
        let written = stream.frame(&mut screen, &tap, &mut app)?;
        synchronized &= written.starts_with(SYNC_BEGIN) && written.ends_with(SYNC_END);
    }

    let mut scroll = Measure::new(args.frames);
    let up = KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT);
    let down = KeyEvent::new(KeyCode::Down, KeyModifiers::SHIFT);
    // Hold the view well above the end first, so every timed frame is a held
    // frame moving by one row.
    for _ in 0..args.height {
        app.on_key(up);
    }
    for index in 0..args.frames {
        app.on_key(if index % 2 == 0 { up } else { down });
        scroll.frame(&mut screen, &tap, &mut app)?;
    }
    for _ in 0..(args.height as usize * 2) {
        app.on_key(down);
    }

    let mut resize = Measure::new(args.frames);
    for index in 0..args.frames {
        let width = if index % 2 == 0 { args.width } else { args.width - 1 };
        screen
            .resize(Rect::new(0, 0, width, args.height))
            .map_err(|error| error.to_string())?;
        resize.frame(&mut screen, &tap, &mut app)?;
    }

    Ok(format!(
        "{{\"width\":{},\"height\":{},\"frames\":{},\"synchronized\":{},\"steady\":{},\"stream\":{},\"scroll\":{},\"resize\":{}}}",
        args.width,
        args.height,
        args.frames,
        synchronized,
        steady.json(),
        stream.json(),
        scroll.json(),
        resize.json()
    ))
}

/// One streamed delta: prose, and every so often a line of a list or a code
/// block, so the open answer keeps growing the way a real one does.
fn delta(index: usize) -> String {
    match index % 10 {
        3 => format!("\n- item {index} keeps the list going\n"),
        7 => format!("\n```rust\nlet value_{index} = render(frame, {index});\n```\n"),
        9 => format!("\n한글 문장 {index}: 줄바꿈은 셀 너비로 계산합니다. "),
        _ => format!("word{index} the quick brown fox jumps over the lazy dog "),
    }
}

/// A session with `TURNS` finished turns and one still streaming.
fn session() -> App {
    let (_sender, receiver) = mpsc::channel();
    let mut app = App::new("frame profile".to_string(), receiver);
    for turn in 0..TURNS {
        let transcript = &mut app.transcript;
        if turn % 2 == 0 {
            transcript.push_user(format!("turn {turn}: explain how the pane measures wrapped rows"));
        } else {
            transcript.push_user(format!("{turn}번째 질문: 좁은 터미널에서 한글이 어떻게 줄바꿈되나요?"));
        }
        let read = format!("call-read-{turn}");
        transcript.tool_start(&read, "read");
        transcript.tool_input(&read, "{\"path\":\"crates/tui/src/pane.rs\"}");
        transcript.tool_done(&read, "read", Some(&source_listing(turn)), None);

        let bash = format!("call-bash-{turn}");
        transcript.tool_start(&bash, "bash");
        transcript.tool_input(&bash, "{\"command\":\"cargo test -p horon-tui -- --test-threads=1\"}");
        if turn % 3 == 0 {
            transcript.tool_done(
                &bash,
                "bash",
                Some("error[E0308]: mismatched types\n --> crates/tui/src/lib.rs:871:9\n  = note: expected `usize`, found `u16`\n"),
                Some("exit status 101"),
            );
        } else {
            transcript.tool_done(&bash, "bash", Some(&test_output(turn)), None);
        }

        let edit = format!("call-edit-{turn}");
        transcript.tool_start(&edit, "edit");
        transcript.tool_input(&edit, "{\"path\":\"crates/tui/src/pane.rs\"}");
        transcript.tool_done(&edit, "edit", Some(&edit_output(turn)), None);

        transcript.push_assistant(answer(turn));
    }
    app.transcript.tool_start("call-grep-live", "grep");
    app.transcript.tool_input(
        "call-grep-live",
        "{\"pattern\":\"block_source\",\"path\":\"crates/tui/src\"}",
    );
    app
}

fn source_listing(turn: usize) -> String {
    let mut text = String::new();
    for line in 0..30 {
        text.push_str(&format!(
            "    let row_{line} = wrap::wrap_line(&line_{turn}, width); // {line}\n"
        ));
    }
    text
}

fn test_output(turn: usize) -> String {
    let mut text = String::new();
    for test in 0..24 {
        text.push_str(&format!("test pane::tests::case_{turn}_{test} ... ok\n"));
    }
    text.push_str("test result: ok. 24 passed; 0 failed\n");
    text
}

fn edit_output(turn: usize) -> String {
    format!(
        "Edited crates/tui/src/pane.rs\n\nFile diff:\n```diff\n--- a/crates/tui/src/pane.rs\n+++ b/crates/tui/src/pane.rs\n@@ -{turn},4 +{turn},4 @@\n fn follow_rows(app: &App) {{\n-    let rows = Vec::new();\n+    let mut rows = Vec::with_capacity(capacity);\n     rows.reverse();\n }}\n```\n"
    )
}

fn answer(turn: usize) -> String {
    format!(
        "## Turn {turn}: wrapping is measurement\n\n\
         The pane walks the conversation from the newest item and wraps each block against the pane width, \
         so one logical line can occupy more rows than the pane has.\n\n\
         - a held view skips whole blocks by their measured height\n\
         - the block at the edge is wrapped again for the rows it shows\n\
         - 한글과 漢字는 두 칸을 차지합니다\n\n\
         | step | rows | cost |\n| --- | ---: | ---: |\n| measure | 120 | 0.4 ms |\n| draw | 40 | 0.2 ms |\n\n\
         ```rust\nfn rows(block: &Block, width: u16) -> usize {{\n    block.height(width) + {turn}\n}}\n```\n"
    )
}
