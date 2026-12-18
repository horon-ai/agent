//! Behavioral integration tests for `sharpshooter`, redaction, and
//! git-worktree shared project bank resolution.

use horon_agent_base::memory_backends::redact;
#[test]
fn redaction_strips_known_tokens_jwts_and_assignments() {
    // Construct synthetic credential shapes dynamically so static secret scanners do not false-positive.
    let aws = format!("{}IOSFODNN7EXAMPLE", "AKIA");
    let gh = format!("{}_{}", "ghp", "1234567890abcdefghijklmnopqrstuvwxyz");
    let npm = format!("{}_{}", "npm", "1234567890abcdefghijklmnopqrstuvwxyz");
    let slack = format!("{}-1234567890-abcdef123456", "xoxb");
    let google = format!("{}SyDaGmWKa4JsXZ-HjGw7ISLn_3namBGewQe", "AIza");
    let jwt = format!(
        "{}.{}.{}",
        "eyJhbGciOiJIUzI1NiJ9", "eyJzdWIiOiIxMjM0NTY3ODkwIn0", "SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c"
    );
    let raw =
        format!("aws={aws} gh={gh} npm={npm} slack={slack} google={google} jwt={jwt} password=SuperSecretValue1234");
    let clean = redact::redact_memory_secrets(&raw);
    assert!(!clean.contains(&aws), "{clean}");
    assert!(!clean.contains(&gh[..14]), "{clean}");
    assert!(!clean.contains(&npm[..14]), "{clean}");
    assert!(!clean.contains(&slack[..15]), "{clean}");
    assert!(!clean.contains(&google[..14]), "{clean}");
    assert!(!clean.contains("eyJhbGciOiJIUzI1NiJ9"), "{clean}");
    assert!(!clean.contains("SuperSecretValue1234"), "{clean}");
}
