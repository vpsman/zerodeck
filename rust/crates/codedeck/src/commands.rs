//! The orchestration requests CodeDeck sends, as (method, payload) pairs for
//! [`Session::call`](crate::Session::call) and
//! [`Session::subscribe`](crate::Session::subscribe).

use serde_json::{Value, json};

pub const SUBSCRIBE_SHELL: &str = "orchestration.subscribeShell";
pub const SUBSCRIBE_THREAD: &str = "orchestration.subscribeThread";
pub const DISPATCH: &str = "orchestration.dispatchCommand";
pub const LAUNCH_THREAD: &str = "orchestration.launchThread";
/// New threads run in Auto unless the thread settings pick another mode.
pub const DEFAULT_RUNTIME_MODE: &str = "auto";

/// How to answer an approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Accept,
    /// Accept this and the same kind of request for the rest of the session.
    AcceptForSession,
    Decline,
    /// Decline and stop the run.
    Cancel,
}

impl Decision {
    pub fn wire(self) -> &'static str {
        match self {
            Decision::Accept => "accept",
            Decision::AcceptForSession => "acceptForSession",
            Decision::Decline => "decline",
            Decision::Cancel => "cancel",
        }
    }

    pub fn parse(s: &str) -> Option<Decision> {
        Some(match s {
            "accept" | "yes" | "y" => Decision::Accept,
            "session" | "acceptForSession" => Decision::AcceptForSession,
            "decline" | "no" | "n" => Decision::Decline,
            "cancel" | "stop" => Decision::Cancel,
            _ => return None,
        })
    }
}

pub fn subscribe_shell() -> (&'static str, Value) {
    (SUBSCRIBE_SHELL, json!({}))
}

pub fn subscribe_thread(thread_id: &str) -> (&'static str, Value) {
    (
        SUBSCRIBE_THREAD,
        json!({ "threadId": thread_id, "acceptBoundedSnapshot": true }),
    )
}

/// Sends `text` to a thread. If a run is active the server decides whether it
/// steers that run or queues behind it.
pub fn send_message(thread_id: &str, text: &str) -> (&'static str, Value) {
    (
        DISPATCH,
        json!({
            "type": "message.dispatch",
            "createdBy": "user",
            "creationSource": "mobile",
            "commandId": uuid(),
            "threadId": thread_id,
            "messageId": uuid(),
            "text": text,
            "attachments": [],
            "dispatchMode": { "type": "start_immediately" },
        }),
    )
}

pub fn respond(
    thread_id: &str,
    request_id: &str,
    decision: Decision,
    feedback: Option<&str>,
) -> (&'static str, Value) {
    let mut payload = json!({
        "type": "runtime-request.respond",
        "commandId": uuid(),
        "threadId": thread_id,
        "requestId": request_id,
        "decision": decision.wire(),
    });
    if let Some(f) = feedback.filter(|f| !f.is_empty()) {
        payload["feedback"] = json!(f);
    }
    (DISPATCH, payload)
}

pub fn interrupt(thread_id: &str, run_id: &str) -> (&'static str, Value) {
    (
        DISPATCH,
        json!({ "type": "run.interrupt", "commandId": uuid(), "threadId": thread_id, "runId": run_id }),
    )
}

/// Starts a new thread in a project with the server's default model unless
/// `model` is given as (provider instance, model).
pub fn launch_thread(
    project_id: &str,
    text: &str,
    model: Option<(&str, &str)>,
    runtime_mode: &str,
) -> (String, (&'static str, Value)) {
    let thread_id = uuid();
    let mut payload = json!({
        "commandId": uuid(),
        "threadId": thread_id,
        "projectId": project_id,
        "title": text.trim().chars().take(80).collect::<String>(),
        "creationSource": "mobile",
        "runtimeMode": runtime_mode,
        "interactionMode": "default",
        "workspaceStrategy": { "type": "root" },
        "initialMessage": { "text": text, "attachments": [] },
    });
    if let Some((instance, model)) = model {
        payload["modelSelection"] = json!({ "instanceId": instance, "model": model });
    }
    (thread_id.clone(), (LAUNCH_THREAD, payload))
}

pub fn model(config: &Value) -> Option<(&str, &str)> {
    config["providers"]
        .as_array()?
        .iter()
        .filter(|p| p["enabled"] == true && p["installed"] == true)
        .find_map(|p| {
            let models = p["models"].as_array()?;
            let model = models
                .iter()
                .find(|m| m["isDefault"] == true)
                .or_else(|| models.first())?;
            Some((p["instanceId"].as_str()?, model["slug"].as_str()?))
        })
}

pub fn archive(thread: &str, archive: bool) -> (&'static str, Value) {
    (
        DISPATCH,
        json!({"type":if archive {"thread.archive"} else {"thread.unarchive"}, "commandId":uuid(),"threadId":thread}),
    )
}

pub fn create_project(path: &str, title: &str) -> (&'static str, Value) {
    (
        "projects.mutate",
        json!({"type":"project.create","projectId":uuid(),"commandId":uuid(),"workspaceRoot":path,"title":title}),
    )
}

/// A random (version 4) UUID.
pub fn uuid() -> String {
    let mut b = [0u8; 16];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut b))
        .is_err()
    {
        // Not expected on Linux; still unique enough for command ids.
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        b[..16].copy_from_slice(&(t.as_nanos() ^ (std::process::id() as u128) << 64).to_le_bytes());
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuids_look_right() {
        let u = uuid();
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
        assert!(matches!(&u[19..20], "8" | "9" | "a" | "b"));
        assert_ne!(u, uuid());
    }

    #[test]
    fn respond_carries_feedback_only_when_given() {
        let (_, p) = respond("t", "r", Decision::Decline, Some("use /tmp"));
        assert_eq!(
            (p["decision"].as_str(), p["feedback"].as_str()),
            (Some("decline"), Some("use /tmp"))
        );
        let (_, p) = respond("t", "r", Decision::Accept, Some(""));
        assert!(p.get("feedback").is_none());
    }
}
