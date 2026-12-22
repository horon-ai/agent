//! What the long texts of a conversation cost, remembered.
//!
//! Every step of a turn prices the whole conversation several times, and only its
//! last messages are new. A text is found again by a hash of all of it, so one
//! that was changed is priced again, whoever holds it.

use foldhash::quality::RandomState;
use horon_agent_token_estimate::{TokenFamily, estimate_tokens_for_family};
use std::collections::HashMap;
use std::hash::BuildHasher;
use std::sync::{LazyLock, Mutex, PoisonError};

/// The shortest text that is remembered. Pricing a shorter one is about as fast as
/// finding it.
const SHORTEST: usize = 256;

/// The most texts that are remembered, which takes about 300 KB.
const MOST: usize = 14_000;

#[derive(Default)]
struct Priced {
    hasher: RandomState,
    /// The price of a text by its hash.
    prices: Mutex<HashMap<u64, usize, RandomState>>,
}

static PRICED: LazyLock<Priced> = LazyLock::new(Priced::default);

/// [`estimate_tokens_for_family`], which reads a long text only once.
pub(crate) fn text_token_count(text: &str, family: TokenFamily) -> usize {
    if text.len() < SHORTEST {
        return estimate_tokens_for_family(text, family);
    }
    let key = PRICED.hasher.hash_one((text, family == TokenFamily::Cl100k));
    let prices = || PRICED.prices.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(price) = prices().get(&key) {
        return *price;
    }
    let price = estimate_tokens_for_family(text, family);
    let mut prices = prices();
    if prices.len() >= MOST {
        // The conversations in use are priced again by their next step.
        prices.clear();
    }
    prices.insert(key, price);
    price
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_text_costs_what_the_estimator_says_for_each_vocabulary() {
        let text = "\u{d55c}\u{ad6d}\u{c5b4} words ".repeat(100);
        let mut changed = text.clone();
        changed.replace_range(..3, "abc");
        for _ in 0..2 {
            for family in [TokenFamily::O200k, TokenFamily::Cl100k] {
                for text in [&text, &changed] {
                    assert_eq!(text_token_count(text, family), estimate_tokens_for_family(text, family));
                }
            }
        }
        assert_ne!(
            text_token_count(&text, TokenFamily::O200k),
            text_token_count(&text, TokenFamily::Cl100k)
        );
    }
}
