//! Desktop notification parser for `OSC 9` and `OSC 99` (Kitty Desktop Notifications).

use std::collections::HashMap;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as Base64;

/// Maximum bytes accepted for a single notification OSC payload.
pub const MAX_NOTIFICATION_PAYLOAD_SIZE: usize = 64 * 1024;

/// Maximum number of concurrent pending chunked `OSC 99` notifications.
const MAX_PENDING_NOTIFICATIONS: usize = 16;

/// Completed desktop notification ready to hand off to the UI layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopNotification {
    pub id: Option<String>,
    pub title: String,
    pub body: String,
}

#[derive(Default, Debug)]
struct PendingNotification {
    title: String,
    body: String,
}

/// Tracks chunked `OSC 99` notifications (`d=0` fragments) across escape sequences.
#[derive(Default, Debug)]
pub struct NotificationState {
    pending: HashMap<String, PendingNotification>,
}

impl NotificationState {
    /// Parse an `OSC 9;<payload>` sequence.
    ///
    /// Ignores `OSC 9;4;...` (ConEmu/Windows Terminal progress reports) and empty payloads.
    pub fn parse_osc9(&self, payload: &[u8]) -> Option<DesktopNotification> {
        let text = String::from_utf8_lossy(payload);
        let body = text.trim();
        if body.is_empty() || body.starts_with("4;") {
            return None;
        }
        Some(DesktopNotification { id: None, title: String::new(), body: body.to_owned() })
    }

    /// Parse an `OSC 99;<metadata>;<payload>` sequence (Kitty Desktop Notifications).
    ///
    /// Supports `i=<id>`, `p=title|body`, `d=0|1`, and `e=0|1` (base64). Returns `Some`
    /// once a notification completes (`d=1`, the default) with a non-empty title or body.
    pub fn parse_osc99(&mut self, bytes: &[u8]) -> Option<DesktopNotification> {
        let (meta_bytes, payload_bytes) = match bytes.iter().position(|&b| b == b';') {
            Some(idx) => (&bytes[..idx], &bytes[idx + 1..]),
            None => (bytes, &[][..]),
        };

        let meta = std::str::from_utf8(meta_bytes).ok()?;
        let mut id: Option<String> = None;
        let mut payload_type = "title";
        let mut done = true;
        let mut base64_encoded = false;

        for part in meta.split(':') {
            if part.is_empty() {
                continue;
            }
            let Some((key, val)) = part.split_once('=') else {
                continue;
            };
            match key {
                "i" => {
                    if !val.is_empty() {
                        id = Some(val.to_owned());
                    }
                },
                "p" => payload_type = val,
                "d" => done = val != "0",
                "e" => base64_encoded = val == "1",
                _ => {},
            }
        }

        // Ignore non-text payload types (icon/buttons/close/query) for now.
        if !matches!(payload_type, "title" | "body") {
            return None;
        }

        let decoded = if base64_encoded {
            let filtered: Vec<u8> =
                payload_bytes.iter().copied().filter(|b| !b.is_ascii_whitespace()).collect();
            Base64.decode(&filtered).ok()?
        } else {
            payload_bytes.to_vec()
        };
        let text = String::from_utf8_lossy(&decoded).into_owned();

        let key = id.clone().unwrap_or_default();
        if !done {
            if self.pending.len() >= MAX_PENDING_NOTIFICATIONS && !self.pending.contains_key(&key) {
                self.pending.clear();
            }
            let entry = self.pending.entry(key).or_default();
            let target = if payload_type == "body" { &mut entry.body } else { &mut entry.title };
            let remaining = MAX_NOTIFICATION_PAYLOAD_SIZE.saturating_sub(target.len());
            if text.len() <= remaining {
                target.push_str(&text);
            }
            return None;
        }

        let mut notif = self.pending.remove(&key).unwrap_or_default();
        let target = if payload_type == "body" { &mut notif.body } else { &mut notif.title };
        let remaining = MAX_NOTIFICATION_PAYLOAD_SIZE.saturating_sub(target.len());
        if text.len() <= remaining {
            target.push_str(&text);
        }

        let title = notif.title.trim().to_owned();
        let body = notif.body.trim().to_owned();
        if title.is_empty() && body.is_empty() {
            return None;
        }

        Some(DesktopNotification { id, title, body })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_osc9_notification_and_progress_skip() {
        let state = NotificationState::default();
        let n = state.parse_osc9(b"Build finished").unwrap();
        assert_eq!(n.title, "");
        assert_eq!(n.body, "Build finished");
        assert!(state.parse_osc9(b"4;1;50").is_none());
        assert!(state.parse_osc9(b"   ").is_none());
    }

    #[test]
    fn test_osc99_single_and_chunked_base64() {
        let mut state = NotificationState::default();

        // Simple single-fragment title.
        let n = state.parse_osc99(b";Hello world").unwrap();
        assert_eq!(n.id, None);
        assert_eq!(n.title, "Hello world");
        assert_eq!(n.body, "");

        // Chunked title + base64 body.
        assert!(state.parse_osc99(b"i=job1:p=title:d=0;Cargo").is_none());
        let body_b64 = Base64.encode(b"Tests passed!");
        let raw = format!("i=job1:p=body:e=1:d=1;{body_b64}");
        let n = state.parse_osc99(raw.as_bytes()).unwrap();
        assert_eq!(n.id.as_deref(), Some("job1"));
        assert_eq!(n.title, "Cargo");
        assert_eq!(n.body, "Tests passed!");
    }
}
