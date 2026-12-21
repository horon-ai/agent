//! Every gallery scene, at every size the design names, in both glyph sets.
//!
//! The gallery is the catalogue of what the screen can show: each scene puts
//! one element into each of its states. Drawing all of them at four sizes and
//! with the unicode and ascii presets is what proves the redesign holds up
//! where it is narrow, short or limited to ASCII, and the checks below pin the
//! promises a reader relies on: every state of a tool call says its word, an
//! approval never hides the command it asks about, and the ascii preset draws
//! its structure with ASCII alone.

use crate::gallery::{self, SCENES};
use crate::theme::SymbolPreset;
use crate::theme::depth::ColorDepth;

/// The terminal sizes the design is checked at: the smallest it promises a
/// layout for, the classic default, a laptop pane and a wide monitor.
const SIZES: [(u16, u16); 4] = [(60, 20), (80, 24), (120, 40), (160, 48)];

/// Whether `character` is a structure glyph the ascii preset must never draw:
/// box lines, blocks, braille spinners, arrows, and the unicode state marks.
fn is_structure_glyph(character: char) -> bool {
    matches!(character as u32, 0x2500..=0x257F | 0x2580..=0x259F | 0x2800..=0x28FF | 0x2190..=0x21FF)
        || matches!(character, '✓' | '✕' | '⊘' | '❯' | '…')
}

/// The structure glyphs a scene's own text contains, which the ascii preset
/// draws as written: they are what the conversation says, not how the screen
/// is built.
fn content_glyphs(scene: &str) -> &'static [char] {
    match scene {
        // The reader sent a message that is only an ellipsis.
        "empty-values" => &['…'],
        // An attached image's thumbnail: its pixels are half blocks, the
        // picture itself rather than the card around it.
        "attachments" => &['▀'],
        _ => &[],
    }
}

fn frame(scene: &str, width: u16, height: u16, preset: SymbolPreset) -> String {
    gallery::frame(scene, width, height, preset, ColorDepth::TrueColor)
        .unwrap_or_else(|error| panic!("{scene} at {width}x{height} {preset:?}: {error}"))
}

#[test]
fn every_scene_draws_at_every_size_in_both_glyph_sets() {
    let mut found = Vec::new();
    for scene in SCENES {
        for (width, height) in SIZES {
            for preset in [SymbolPreset::Unicode, SymbolPreset::Ascii] {
                let screen = frame(scene.name, width, height, preset);
                assert!(
                    !screen.trim().is_empty(),
                    "{} {width}x{height} {preset:?} is blank",
                    scene.name
                );
                if preset == SymbolPreset::Ascii {
                    let allowed = content_glyphs(scene.name);
                    let mut stray: Vec<char> = screen
                        .chars()
                        .filter(|character| is_structure_glyph(*character) && !allowed.contains(character))
                        .collect();
                    stray.sort_unstable();
                    stray.dedup();
                    if !stray.is_empty() {
                        found.push(format!("{} {width}x{height}: {stray:?}", scene.name));
                    }
                }
            }
        }
    }
    assert!(
        found.is_empty(),
        "ascii frames drew structure glyphs:\n{}",
        found.join("\n")
    );
}

/// A wide character (Hangul, Han, an emoji) covers two cells; anything later
/// drawn into the second one would cut it in half. The test backend lists the
/// cells a wide character hides, and in every frame each of them is blank.
#[test]
fn no_frame_draws_over_half_of_a_wide_character() {
    const HIDDEN: &str = " Hidden by multi-width symbols: ";
    let mut found = Vec::new();
    for scene in SCENES {
        for (width, height) in SIZES {
            for preset in [SymbolPreset::Unicode, SymbolPreset::Ascii] {
                let screen = frame(scene.name, width, height, preset);
                for (row, line) in screen.lines().enumerate() {
                    let Some((_, hidden)) = line.split_once(HIDDEN) else {
                        continue;
                    };
                    let blank = hidden.matches(", \" \")").count() + hidden.matches(", \"\")").count();
                    if hidden.matches('(').count() != blank {
                        found.push(format!("{} {width}x{height} {preset:?} row {row}: {line}", scene.name));
                    }
                }
            }
        }
    }
    assert!(found.is_empty(), "wide characters drawn over:\n{}", found.join("\n"));
    let korean = frame("korean-long", 120, 40, SymbolPreset::Unicode);
    for words in ["이모지 줄바꿈: 이미 해결됨", "漢字와 ASCII가 섞여도"] {
        assert!(korean.contains(words), "korean-long lacks {words:?}:\n{korean}");
    }
}

#[test]
fn every_tool_state_says_its_word() {
    let screen = frame("tools-states", 120, 40, SymbolPreset::Unicode);
    for word in [
        "preparing",
        "running",
        "failed",
        "needs approval",
        "allowed always",
        "allowed",
        "denied",
        "not answered",
        "cancelled",
        "ended",
        "no output",
    ] {
        assert!(screen.contains(word), "tools-states lacks {word:?}:\n{screen}");
    }
}

#[test]
fn an_approval_on_a_small_terminal_shows_its_whole_command() {
    let screen = frame("approval", 60, 20, SymbolPreset::Unicode);
    assert!(screen.contains("approval needed"), "{screen}");
    // The command wraps across rows; every piece of it is on screen.
    for piece in [
        "cargo publish --dry-run --locked -p horon-tui",
        "--allow-dirty",
        "/tmp/publish-preview.txt",
        "origin/main..HEAD",
        "crates/agent-sdk",
    ] {
        assert!(screen.contains(piece), "the approval hides {piece:?}:\n{screen}");
    }
}
