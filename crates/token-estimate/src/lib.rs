//! Content-aware token estimation for context budgeting.
//!
//! # Why this exists
//!
//! The compaction trigger has to size a conversation before the provider
//! reports usage, and dividing the character count by four gets that wrong
//! outside English prose: Korean carries about one token per Hangul syllable,
//! and code and JSON carry far more punctuation per character than prose.
//! Undercounting Korean let transcripts overrun the window; overcounting code
//! compacted conversations that still had room.
//!
//! # Design
//!
//! Each whitespace-delimited run is priced by its character mix, using rates
//! fitted against real provider counts per tokenizer family. The crate is
//! dependency-free and allocation-free because it runs on every message of
//! every turn.
//!
//! # Character classes
//!
//! Every character is priced in exactly one class, so no character is free.
//! A non-ASCII character that is neither Hangul nor ASCII is never zero: it is
//! Han, kana, another alphabetic script, or a symbol.
//!
//! | class | covers |
//! |---|---|
//! | Hangul | precomposed syllables, conjoining jamo, compatibility jamo |
//! | Han | CJK ideographs in the base, extension A, compatibility and supplementary blocks, `々`, `〇` |
//! | kana | hiragana, katakana, phonetic extensions, halfwidth katakana, kana supplement |
//! | Arabic | Arabic, Arabic supplement, extended-A, presentation forms |
//! | Indic | Devanagari, Bengali, Gurmukhi, Gujarati, Oriya, Tamil, Telugu, Kannada, Malayalam, Sinhala, Tibetan, Myanmar, Khmer, Tai Tham, Saurashtra |
//! | other letter | every remaining non-ASCII alphabetic character: Cyrillic, Greek, Hebrew, Thai, Georgian, ... |
//! | emoji | pictographs, dingbats, symbols and arrows, plus the variation selector and joiner that compose them |
//! | symbol | every remaining non-ASCII character: CJK punctuation, fullwidth signs, combining marks outside the alphabetic property |
//! | ASCII alphanumeric | `A-Z`, `a-z`, `0-9` |
//! | ASCII punctuation | printable ASCII that is not alphanumeric |
//!
//! # Known limitation
//!
//! The rates are fitted, not derived from a tokenizer, so they hold within
//! roughly ±15% across the anchor set (Korean prose, English prose, Rust
//! source, JSON) rather than exactly. One shape signal refines the character
//! mix: a run that is at least half punctuation is symbol-dense, so its ASCII
//! alphanumeric text is priced per segment between delimiters instead of at
//! the prose rate. The threshold is set where a tokenizer stops merging short
//! segments with their delimiters; a quarter-punctuation threshold overshot
//! the dense JSON anchor by 30%.
//!
//! A character-level rate cannot separate prose from repetition: `漢` costs
//! about 0.58 tokens per character inside Chinese prose but a full token when
//! repeated, because prose reuses characters that the vocabulary merges. The
//! rates are fitted to prose, and the run-length term below stops a short CJK
//! run from taking the prose discount, so estimates stay inside the tested
//! bands in both directions. The one documented limitation is a repeated single
//! character: a real tokenizer splits it per character while prose sets the
//! rate, so that case is underestimated.
//!
//! Arabic and Indic are separate classes for the same reason: cl100k prices
//! Devanagari at over one token per character while Arabic prose stays near
//! 0.73, so one shared rate would underestimate one of them by a quarter.

/// Tokenizer family whose vocabulary prices the estimate.
///
/// The families disagree most on Hangul: o200k merges common Korean substrings
/// into single tokens, while cl100k spends close to one token per syllable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenFamily {
    /// The o200k vocabulary, used by current models.
    O200k,
    /// The older cl100k vocabulary, still used by some providers.
    Cl100k,
}

/// Average ASCII alphanumeric characters covered by one token, measured across
/// prose, code, and JSON.
const ASCII_CHARS_PER_TOKEN: f64 = 4.87;

/// Token cost of one ASCII punctuation character. Punctuation is split far
/// more aggressively than words, so a bracket or comma usually stands alone.
const PUNCT_RATE: f64 = 0.55;

/// Punctuation density, as a percentage of a run's characters, at which the
/// run counts as symbol-dense and its ASCII alphanumerics are priced per
/// segment between delimiters. Below it the prose rate is closer to what a
/// tokenizer does.
///
/// Tuned against the fixtures in `tests/fixtures` and the 15% anchors: at 25%
/// and 35% the dense JSON anchor overshoots its measured count by 30%, because
/// a tokenizer merges two- and three-character segments with their delimiters
/// while one token per segment cannot. Only runs that are at least half
/// punctuation, where that merge stops paying, take the segment price.
const SEGMENT_DENSITY_PERCENT: usize = 50;

/// Character classes that are priced separately. `classify` maps every
/// character to exactly one of these, so no script can contribute nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Hangul,
    Han,
    Kana,
    Arabic,
    Indic,
    OtherLetter,
    Emoji,
    Symbol,
}

/// Characters of shared context over which a CJK run's per-character cost
/// settles. A token covers up to a few characters of its neighbours, so a long
/// run of ideographs pays nearly the full per-character rate while prose, whose
/// characters recur and merge, pays the discounted rate. Fitted at 18, the
/// value that puts both Han prose and repeated Han inside ±10% of their
/// measured counts.
const CJK_MERGE_WINDOW: f64 = 18.0;

/// The smallest share of a Han ideograph's rate that a run can be charged.
/// Short Han runs measure about 0.50 tokens per character and `han_rate` is
/// 0.95 on o200k, so the floor is 0.50 / 0.95. The prose discount alone would
/// charge 0.33 per character and undershoot a short run by a third.
const fn han_min_merge() -> f64 {
    0.53
}

/// The smallest share of a kana character's rate that a run can be charged.
/// Short kana runs measure about 0.667 tokens per character against the same
/// 0.95 rate, so the floor is 0.667 / 0.95.
const fn kana_min_merge() -> f64 {
    0.70
}

/// Share of a CJK character's full rate that a run of `cjk_len` CJK characters
/// is charged. Short runs sit inside prose and merge with their neighbours;
/// long runs do not. `min_merge` holds a short run at the measured rate of its
/// own class instead of the prose discount.
fn cjk_merge(cjk_len: usize, min_merge: f64) -> f64 {
    if cjk_len == 0 {
        return 0.0;
    }
    (1.0 - CJK_MERGE_WINDOW / cjk_len as f64).max(min_merge)
}

impl TokenFamily {
    /// Token cost of a single Hangul character.
    const fn hangul_rate(self) -> f64 {
        match self {
            Self::O200k => 0.78,
            Self::Cl100k => 1.22,
        }
    }

    /// Token cost of a single Han ideograph before the run-length term. A
    /// repeated ideograph costs about a full token on o200k and two on cl100k;
    /// inside prose the vocabulary merges it with its neighbours, so the run
    /// term below discounts this rate. Measured 0.58 per character in prose and
    /// 1.00 repeated on o200k.
    const fn han_rate(self) -> f64 {
        match self {
            Self::O200k => 0.95,
            Self::Cl100k => 1.90,
        }
    }

    /// Token cost of a single kana character before the run-length term.
    /// cl100k holds kana in its vocabulary while Han ideographs fall back to
    /// bytes, which is why the two are priced apart.
    const fn kana_rate(self) -> f64 {
        match self {
            Self::O200k => 0.95,
            Self::Cl100k => 1.04,
        }
    }

    /// Token cost of a single Arabic character.
    const fn arabic_rate(self) -> f64 {
        match self {
            Self::O200k => 0.38,
            Self::Cl100k => 0.88,
        }
    }

    /// Token cost of a single Indic character. cl100k splits Devanagari at over
    /// one token per character, so it cannot share the Arabic rate.
    const fn indic_rate(self) -> f64 {
        match self {
            Self::O200k => 0.38,
            Self::Cl100k => 1.20,
        }
    }

    /// Token cost of a single alphabetic character outside the scripts above:
    /// Cyrillic, Greek, Hebrew, Thai and the rest.
    const fn other_letter_rate(self) -> f64 {
        match self {
            Self::O200k => 0.30,
            Self::Cl100k => 0.50,
        }
    }

    /// Token cost of a single non-ASCII symbol. CJK punctuation, arrows and
    /// fullwidth signs cost about one token each.
    const fn symbol_rate(self) -> f64 {
        match self {
            Self::O200k => 0.90,
            Self::Cl100k => 1.00,
        }
    }

    /// Token cost of a single emoji codepoint. Emoji are three to four bytes and
    /// never merged into a neighbouring token, so they cost about two tokens
    /// each rather than one.
    const fn emoji_rate(self) -> f64 {
        match self {
            Self::O200k => 2.00,
            Self::Cl100k => 2.00,
        }
    }
}

/// Estimates the token count of `text` for the current o200k vocabulary.
pub fn estimate_tokens(text: &str) -> usize {
    estimate_tokens_for_family(text, TokenFamily::O200k)
}

/// Estimates the token count of `text` for `family`.
///
/// The result is never zero: an empty string still occupies a token boundary in
/// a request, and zero would let a caller treat it as free.
pub fn estimate_tokens_for_family(text: &str, family: TokenFamily) -> usize {
    let bytes = text.as_bytes();
    let mut tokens = 0.0_f64;
    let mut at = 0;
    let kind_at = |at: usize| bytes.get(at).map(|byte| BYTE_KINDS[usize::from(*byte)]);
    while at < bytes.len() {
        // Length of the ASCII alphanumeric segment in progress. Everything else
        // ends it, so a dense JSON or code run prices each short identifier or
        // number separately instead of averaging out at the prose rate.
        let mut segment = 0;
        while kind_at(at) == Some(ByteKind::Alphanumeric) {
            segment += 1;
            at += 1;
        }
        if matches!(kind_at(at), None | Some(ByteKind::Break)) {
            // A plain word, as most of a transcript is, or nothing.
            if segment > 0 {
                tokens += (segment as f64 / ASCII_CHARS_PER_TOKEN).max(1.0);
            }
            at += 1;
            continue;
        }
        let mut run = Run::default();
        while let Some(&byte) = bytes.get(at) {
            match BYTE_KINDS[usize::from(byte)] {
                ByteKind::Alphanumeric => {
                    segment += 1;
                    at += 1;
                    continue;
                }
                ByteKind::Break => break,
                ByteKind::Punctuation => {
                    run.punctuation += 1;
                    at += 1;
                }
                ByteKind::Blank => {
                    run.blanks += 1;
                    at += 1;
                }
                ByteKind::Script => {
                    // Whole characters were passed, so another one starts here.
                    let Some(c) = text.get(at..).and_then(|rest| rest.chars().next()) else {
                        break;
                    };
                    run.scripts[classify(c) as usize] += 1;
                    run.script_chars += 1;
                    at += c.len_utf8();
                }
            }
            run.end_segment(segment);
            segment = 0;
        }
        run.end_segment(segment);
        // The byte that ended the run.
        at += 1;
        tokens += run.tokens(family);
    }
    ((tokens + 0.5) as usize).max(1)
}

/// What a byte is to the estimate.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ByteKind {
    /// An ASCII letter or digit.
    Alphanumeric,
    /// Only the whitespace characters that actually appear in transcripts split
    /// a run, so rare controls cannot silently break a token in two.
    Break,
    /// Other ASCII whitespace, which costs nothing.
    Blank,
    Punctuation,
    /// Part of a character that is not ASCII.
    Script,
}

/// The kind of every byte. A transcript is priced several times in every step of
/// a turn, so the common characters are looked up and never decoded.
static BYTE_KINDS: [ByteKind; 256] = {
    let mut kinds = [ByteKind::Script; 256];
    let mut byte = 0_u8;
    while byte.is_ascii() {
        kinds[byte as usize] = if byte.is_ascii_alphanumeric() {
            ByteKind::Alphanumeric
        } else if matches!(byte, b' ' | b'\t' | b'\r' | b'\n') {
            ByteKind::Break
        } else if byte.is_ascii_whitespace() {
            ByteKind::Blank
        } else {
            ByteKind::Punctuation
        };
        byte += 1;
    }
    kinds
};

/// The character mix of one run between two breaks.
#[derive(Default)]
struct Run {
    alphanumerics: usize,
    punctuation: usize,
    blanks: usize,
    /// What the alphanumeric segments cost one by one.
    segment_tokens: usize,
    script_chars: usize,
    /// How many characters there are of each [`CharClass`].
    scripts: [usize; CharClass::Symbol as usize + 1],
}

impl Run {
    /// Close an ASCII alphanumeric segment, charging it at the measured
    /// characters-per-token rate with a floor of one token.
    fn end_segment(&mut self, chars: usize) {
        self.alphanumerics += chars;
        // 4.87 characters per token, rounded up.
        self.segment_tokens += (chars * 100).div_ceil(487);
    }

    fn chars(&self) -> usize {
        self.alphanumerics + self.punctuation + self.blanks + self.script_chars
    }

    fn tokens(&self, family: TokenFamily) -> f64 {
        // A run that is at least half punctuation is symbol-dense: a tokenizer
        // splits it at most delimiters, so short identifiers and numbers each
        // cost about a token and averaging the whole run at the prose rate
        // undershoots. Word-like runs keep the prose rate.
        let alphanumeric = if self.punctuation * 100 >= self.chars() * SEGMENT_DENSITY_PERCENT {
            self.segment_tokens as f64
        } else {
            self.alphanumerics as f64 / ASCII_CHARS_PER_TOKEN
        };
        let script = if self.script_chars == 0 {
            0.0
        } else {
            self.script_tokens(family)
        };
        if self.count(CharClass::Hangul) > 0 {
            // Hangul syllables already account for most of a mixed run, and
            // charging its punctuation again was measured to overshoot Korean
            // samples, so only the ASCII tail is added here.
            return script + alphanumeric;
        }
        // A one-character run still costs a token, hence the floor of one
        // before punctuation is added on top. A run of non-ASCII script
        // characters is priced as a whole, so the floor applies to the
        // script cost rather than being charged again beside it.
        (script + alphanumeric).max(1.0) + self.punctuation as f64 * PUNCT_RATE
    }

    fn count(&self, class: CharClass) -> usize {
        self.scripts[class as usize]
    }

    fn script_tokens(&self, family: TokenFamily) -> f64 {
        let price = |class, rate: f64| self.count(class) as f64 * rate;
        // Han and kana share one run length because both are CJK text that
        // merges across characters inside prose and stops merging when
        // repeated, but each class keeps its own floor.
        let cjk_len = self.count(CharClass::Han) + self.count(CharClass::Kana);
        price(CharClass::Hangul, family.hangul_rate())
            + price(CharClass::Han, family.han_rate()) * cjk_merge(cjk_len, han_min_merge())
            + price(CharClass::Kana, family.kana_rate()) * cjk_merge(cjk_len, kana_min_merge())
            + price(CharClass::Arabic, family.arabic_rate())
            + price(CharClass::Indic, family.indic_rate())
            + price(CharClass::OtherLetter, family.other_letter_rate())
            + price(CharClass::Emoji, family.emoji_rate())
            + price(CharClass::Symbol, family.symbol_rate())
    }
}

/// Prices one non-ASCII character. The ASCII classes are handled before this
/// is reached, so every branch here applies to a character that an earlier
/// version of this crate counted as zero tokens.
fn classify(c: char) -> CharClass {
    let code = c as u32;
    if is_hangul(code) {
        CharClass::Hangul
    } else if is_han(code) {
        CharClass::Han
    } else if is_kana(code) {
        CharClass::Kana
    } else if is_emoji(code) {
        CharClass::Emoji
    } else if is_arabic(code) {
        CharClass::Arabic
    } else if is_indic(code) {
        CharClass::Indic
    } else if c.is_alphabetic() {
        CharClass::OtherLetter
    } else {
        CharClass::Symbol
    }
}

/// Hangul precomposed syllables, conjoining jamo, or compatibility jamo.
fn is_hangul(code: u32) -> bool {
    matches!(code, 0xAC00..=0xD7A3 | 0x1100..=0x11FF | 0x3130..=0x318F)
}

/// CJK ideographs in the base block, extension A, the compatibility block and
/// the supplementary planes, plus the ideographic iteration mark and `〇`.
fn is_han(code: u32) -> bool {
    matches!(
        code,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF | 0x20000..=0x3FFFF | 0x3005 | 0x3007
    )
}

/// Hiragana, katakana, katakana phonetic extensions, halfwidth katakana and its
/// voiced sound marks, and the kana supplement.
fn is_kana(code: u32) -> bool {
    matches!(
        code,
        0x3040..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9F | 0x1B000..=0x1B0FF
    )
}

/// Pictographs, dingbats, miscellaneous symbols and arrows, plus the variation
/// selector, zero-width joiner and combining keycap that compose them.
fn is_emoji(code: u32) -> bool {
    matches!(
        code,
        0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x2B00..=0x2BFF | 0x2300..=0x23FF | 0xFE0F | 0x200D | 0x20E3
    )
}

/// Arabic, Arabic Supplement, Arabic Extended-A, and the presentation forms.
fn is_arabic(code: u32) -> bool {
    matches!(
        code,
        0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF
    )
}

/// The Indic and adjacent South and Southeast Asian scripts, whose cl100k cost
/// per character is far above Arabic and Cyrillic.
fn is_indic(code: u32) -> bool {
    matches!(
        code,
        0x0900..=0x0DFF
            | 0x0E00..=0x0EFF
            | 0x0F00..=0x0FFF
            | 0x1000..=0x109F
            | 0x1780..=0x17FF
            | 0x1A00..=0x1AAF
            | 0xA8E0..=0xA8FF
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every class must be charged something. A zero rate prices a whole script
    /// at nothing, and that failure is silent: the transcript overruns the
    /// window and the provider rejects the request.
    #[test]
    fn every_script_class_is_charged() {
        for family in [TokenFamily::O200k, TokenFamily::Cl100k] {
            assert!(
                family.hangul_rate() > 0.0,
                "{family:?}: hangul rate {} is not positive",
                family.hangul_rate()
            );
            assert!(
                family.han_rate() > 0.0,
                "{family:?}: han rate {} is not positive",
                family.han_rate()
            );
            assert!(
                family.kana_rate() > 0.0,
                "{family:?}: kana rate {} is not positive",
                family.kana_rate()
            );
            assert!(
                family.arabic_rate() > 0.0,
                "{family:?}: arabic rate {} is not positive",
                family.arabic_rate()
            );
            assert!(
                family.indic_rate() > 0.0,
                "{family:?}: indic rate {} is not positive",
                family.indic_rate()
            );
            assert!(
                family.other_letter_rate() > 0.0,
                "{family:?}: other letter rate {} is not positive",
                family.other_letter_rate()
            );
            assert!(
                family.symbol_rate() > 0.0,
                "{family:?}: symbol rate {} is not positive",
                family.symbol_rate()
            );
            assert!(
                family.emoji_rate() > 0.0,
                "{family:?}: emoji rate {} is not positive",
                family.emoji_rate()
            );
        }
        // Shared rates are read through a binding so the guard survives a
        // constant being edited to zero without failing the build instead.
        for (name, rate) in [
            ("ascii chars per token", ASCII_CHARS_PER_TOKEN),
            ("punctuation", PUNCT_RATE),
            ("han floor", han_min_merge()),
            ("kana floor", kana_min_merge()),
        ] {
            assert!(rate > 0.0, "{name} {rate} is not positive");
        }
    }
}
