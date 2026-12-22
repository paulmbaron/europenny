//! An opt-in Codex UserPromptSubmit hook. Only an authenticated, complete
//! prompt selected for a decision reaches the note writer. No prompt spool,
//! chat history scan or transcript archive. Local processes able to read
//! the key or invoke the hook are trusted, like the local transcript writer.

use std::{io::Read, path::Path};

use chrono::{DateTime, SecondsFormat, Utc};
use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::note::MAX_TEXT_CHARS;
use crate::transcript::SHORT_QUOTE_CHARS;
use crate::{By, NoteDraft, SessionError, Transcript, read_transcript};

const KEY: &str = "EUROPENNY_CODEX_KEY_FILE";
const PREFIX: &str = "cx1.";
const REFUSAL: &str =
    "the Codex receipt does not match this complete prompt and turn, or has expired";
const MAX_AGE_MS: i64 = 30 * 60 * 1000;

#[derive(Deserialize)]
struct Submit {
    hook_event_name: String,
    session_id: String,
    turn_id: String,
    prompt: String,
}

fn key(path: &Path) -> Result<[u8; 32], SessionError> {
    let bad = || SessionError::refused("a private, absolute 32-byte Codex key file is required");
    if !path.is_absolute()
        || !path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() == 32)
    {
        return Err(bad());
    }
    let mut buf = [0; 32];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut buf))
        .map_err(|_| bad())?;
    Ok(buf)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(encoded, "{b:02x}");
    }
    encoded
}

fn mac(key: &[u8; 32], id: &str, quote: &str) -> Result<Hmac<Sha256>, SessionError> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key)
        .map_err(|_| SessionError::refused("invalid Codex key"))?;
    mac.update(b"europenny/codex/prompt/v1\0");
    mac.update(id.as_bytes());
    mac.update(&[0]);
    mac.update(quote.as_bytes());
    Ok(mac)
}

fn eligible(s: &str) -> bool {
    (SHORT_QUOTE_CHARS..=MAX_TEXT_CHARS).contains(&s.chars().count())
        && !s.chars().any(char::is_control)
        && !s.contains(['<', '>'])
        && !s.ends_with('?')
}

/// Return only the hook's additional context. No prompt or key is printed.
/// Unsupported events and prompts get no receipt.
pub fn codex_prompt(input: &[u8], path: &Path, now: i64) -> Result<Option<String>, SessionError> {
    let s: Submit = serde_json::from_slice(input)
        .map_err(|_| SessionError::refused("expected a Codex UserPromptSubmit event"))?;
    let quote = s.prompt.trim();
    if s.hook_event_name != "UserPromptSubmit" || !eligible(quote) {
        return Ok(None);
    }
    if s.session_id.trim().is_empty() || s.turn_id.trim().is_empty() {
        return Err(SessionError::refused("missing Codex thread or turn ID"));
    }
    // The client IDs are opaque and must never become file paths.
    let turn = Sha256::digest(serde_json::json!([s.session_id, s.turn_id]).to_string());
    let id = format!("codex-{}-{now}", hex(&turn[..16]));
    let tag = mac(&key(path)?, &id, quote)?.finalize().into_bytes();
    let stamp = format!("{PREFIX}{}", hex(&tag));
    Ok(Some(format!(
        "europenny receipt for this turn only: session={id} stamp={stamp} . Only for a clear, standalone personal decision, use the europenny skill and session_note now. Skip tasks, questions, secrets, pasted or mixed text and ambiguity. Never manufacture a receipt."
    )))
}

pub(crate) fn checked(
    d: &NoteDraft,
    by: By,
    now: &str,
) -> Result<Option<Transcript>, SessionError> {
    let Some(tag) = d.stamp.strip_prefix(PREFIX) else {
        return Ok(None);
    };
    let path = std::env::var_os(KEY)
        .ok_or_else(|| SessionError::refused("Codex receipts are not enabled on this server"))?;
    verify(d, by, now, tag, Path::new(&path)).map(Some)
}

fn verify(
    d: &NoteDraft,
    by: By,
    now: &str,
    tag: &str,
    path: &Path,
) -> Result<Transcript, SessionError> {
    let invalid = || SessionError::refused(REFUSAL);
    let [r] = d.resolutions.as_slice() else {
        return Err(invalid());
    };
    if by != By::Full
        || d.reread
        || d.reader_session.is_some()
        || !d.log.is_empty()
        || !d.new_projects.is_empty()
        || r.kind != "decision"
        || r.position != 1
        || r.subject.is_some()
        || r.key.is_some()
        || r.unit.is_some()
        || r.value.is_some()
        || r.text != r.quote
        || !eligible(&r.quote)
        || !d.session.starts_with("codex-")
        || tag.len() != 64
        || !tag.is_ascii()
    {
        return Err(invalid());
    }
    let mut signature = [0u8; 32];
    for (i, byte) in signature.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&tag[2 * i..2 * i + 2], 16).map_err(|_| invalid())?;
    }
    mac(&key(path)?, &d.session, &r.quote)?
        .verify_slice(&signature)
        .map_err(|_| invalid())?;
    let ms = d
        .session
        .rsplit('-')
        .next()
        .and_then(|n| n.parse::<i64>().ok())
        .ok_or_else(invalid)?;
    let now = DateTime::parse_from_rfc3339(now)
        .map_err(|_| invalid())?
        .timestamp_millis();
    // The MCP clock has second precision. The hook keeps milliseconds
    // to order decisions correctly even within one second.
    if ms.div_euclid(1000) > now.div_euclid(1000) || now.saturating_sub(ms) > MAX_AGE_MS {
        return Err(invalid());
    }
    let time = DateTime::<Utc>::from_timestamp_millis(ms)
        .ok_or_else(invalid)?
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    // Adapt the checked input in memory to reuse the existing quote, topic,
    // correction and precedence rules. No other turn can be read from it.
    let row = serde_json::json!({
        "type":"user", "message":{"role":"user","content":r.quote}, "sessionId":d.session,
        "timestamp":time, "origin":{"kind":"human"}, "promptSource":"typed"
    })
    .to_string()
        + "\n";
    read_transcript(
        row.as_bytes(),
        row.len() as u64,
        crate::MAX_LINE_BYTES,
        Some(&d.session),
    )
    .map_err(|_| invalid())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const MESSAGE: &str = "I will only consider jobs in Berlin.";
    const TIME: &str = "2026-12-22T13:45:00.423Z";

    fn submit(prompt: &str, path: &Path) -> Option<String> {
        let input = json!({
            "hook_event_name":"UserPromptSubmit", "session_id":"thread",
            "turn_id":"turn", "prompt":prompt, "transcript_path":null,
        });
        let ms = DateTime::parse_from_rfc3339(TIME)
            .unwrap()
            .timestamp_millis();
        codex_prompt(input.to_string().as_bytes(), path, ms).unwrap()
    }

    #[test]
    fn only_a_complete_prompt_in_this_turn_can_be_noted() {
        let tmp = tempfile::tempdir().unwrap();
        let k = tmp.path().join("key");
        std::fs::write(&k, [13; 32]).unwrap();
        let context = submit(MESSAGE, &k).unwrap();
        assert!(!context.contains("Berlin"));
        let field = |name| {
            context
                .split_whitespace()
                .find_map(|s| s.strip_prefix(name))
                .unwrap()
        };
        let mut d: NoteDraft = serde_json::from_value(json!({
            "session":field("session="), "stamp":field("stamp="),
            "resolutions":[{"position":1,"kind":"decision","area":"general",
                "topic":"job-location","text":MESSAGE,"quote":MESSAGE}]
        }))
        .unwrap();
        let check = |draft: &NoteDraft, by: By, at: &str| {
            verify(draft, by, at, draft.stamp.strip_prefix(PREFIX).unwrap(), &k)
        };
        let t = check(&d, By::Full, "2026-12-22T13:45:00Z").unwrap();
        assert_eq!(t.messages.len(), 1);
        assert_eq!(t.messages[0].own_text(), MESSAGE);
        assert!(check(&d, By::Unattended, TIME).is_err());
        assert!(check(&d, By::Full, "2026-12-22T14:16:00Z").is_err());
        assert!(check(&d, By::Full, "2026-12-22T13:44:59Z").is_err());
        let mut altered = d.clone();
        altered.session.push('x');
        assert!(check(&altered, By::Full, TIME).is_err());
        altered = d.clone();
        altered.resolutions[0].text = "Invented summary".into();
        assert!(check(&altered, By::Full, TIME).is_err());
        altered.resolutions[0].quote = altered.resolutions[0].text.clone();
        assert!(check(&altered, By::Full, TIME).is_err());
        d.resolutions.push(d.resolutions[0].clone());
        assert!(check(&d, By::Full, TIME).is_err());
    }

    #[test]
    fn ambiguous_and_large_inputs_are_skipped_without_a_key() {
        let tmp = tempfile::tempdir().unwrap();
        let k = tmp.path().join("missing");
        for s in [
            "Yes.",
            "Can we go to Berlin instead?",
            "one line\nAnd a second line.",
            &"a".repeat(301),
        ] {
            assert!(submit(s, &k).is_none());
        }
    }
}
