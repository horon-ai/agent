//! Whether a provider's error says that the request does not fit the model's
//! context window. No wire has one code for it, so the words decide.

/// Phrases that servers use for nothing else. Beside each group stands who
/// says it when the phrase is not a common one.
const PHRASES: &[&str] = &[
    "context length",
    "context_length",
    "context window",
    "context limit",
    "maximum context",
    "max context",
    "prompt is too long",
    "input is too long",
    "too many tokens",
    "token limit",
    "token_limit",
    "request too large",
    "length limit",
    "maximum tokens",
    // Groq, together with a code of its own.
    "reduce the length of the messages",
    // llama.cpp
    "context size",
    "exceed_context_size",
    // Gemini
    "maximum number of tokens allowed",
    // vLLM
    "maximum model length",
    // xAI
    "maximum prompt length",
    // Alibaba
    "range of input length",
    // Z.ai
    "prompt exceeds max length",
    "more than max tokens allowed",
];

/// Whether `message` says that the prompt is longer than the model takes.
pub fn is_context_limit_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    let says = |words: &[&str]| words.iter().any(|word| lower.contains(word));
    // Tokens per minute run out too, and shortening the prompt is no cure.
    let by_rate = says(&["rate limit", "rate_limit", "per minute", "per min", "per day", "quota"]);
    let of_the_answer = says(&[
        "max_tokens",
        "max_completion_tokens",
        "max_output_tokens",
        "output tokens",
    ]);
    if by_rate
        && !says(&[
            "request too large",
            "context length",
            "context_length",
            "context window",
        ])
    {
        return false;
    }
    says(PHRASES) || (says(&["exceed"]) && says(&["tokens"]) && !of_the_answer)
}
