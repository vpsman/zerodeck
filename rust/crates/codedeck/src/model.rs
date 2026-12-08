//! What CodeDeck shows, built from the server's streams.
//!
//! Only the fields CodeDeck uses are decoded. Everything is optional or
//! defaulted, so fields a newer server adds or drops don't break decoding.

use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Project {
    pub id: String,
    pub title: String,
    pub workspace_root: String,
    pub repository_identity: Option<RepositoryIdentity>,
    pub archived_at: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryIdentity {
    pub canonical_key: String,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelSelection {
    pub instance_id: String,
    pub model: String,
    pub options: Vec<Value>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Lineage {
    pub relationship_to_parent: Option<String>,
    pub side_chat: bool,
    pub workflow_step: bool,
    pub parent_thread_id: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct PendingRequest {
    pub id: String,
    pub kind: String,
    pub created_at: Option<String>,
    pub blocking: Option<bool>,
    pub user_only: Option<bool>,
}

/// A thread as the thread list sees it.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ThreadSummary {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub model_selection: ModelSelection,
    pub runtime_mode: String,
    pub interaction_mode: String,
    pub branch: Option<String>,
    pub worktree_path: Option<String>,
    /// `idle`, or the latest run's status (`running`, `completed`, `failed`, ...).
    pub status: String,
    #[serde(skip)]
    pub requesting_child: Option<String>,
    pub pending_guest_message_count: u32,
    pub activity_run_status: Option<String>,
    pub latest_run_completed_at: Option<String>,
    pub active_run_id: Option<String>,
    pub latest_run_id: Option<String>,
    pub pending_runtime_request: Option<PendingRequest>,
    pub lineage: Lineage,
    pub last_error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub archived_at: Option<String>,
    pub settled_override: Option<String>,
    pub snoozed_until: Option<String>,
    pub snoozed_at: Option<String>,
    pub settled_at: Option<String>,
    pub pinned_at: Option<String>,
}

impl ThreadSummary {
    pub fn is_child(&self) -> bool {
        self.lineage.side_chat
            || self.lineage.workflow_step
            || (self.lineage.parent_thread_id.is_some()
                && self.lineage.relationship_to_parent.as_deref() != Some("fork"))
    }

    pub fn needs_you(&self) -> bool {
        self.pending_runtime_request.is_some()
            || self.pending_guest_message_count > 0
            || self.requesting_child.is_some()
    }

    pub fn is_busy(&self) -> bool {
        self.active_run_id.is_some()
            || self.activity_run_status.is_some()
            || matches!(
                self.status.as_str(),
                "running" | "starting" | "queued" | "pending" | "preparing" | "waiting"
            )
    }
}

/// The thread list: `orchestration.subscribeShell`.
#[derive(Debug, Clone, Default)]
pub struct Shell {
    pub projects: Vec<Project>,
    pub threads: Vec<ThreadSummary>,
    /// The server has sent everything it had when the stream opened.
    pub ready: bool,
}

impl Shell {
    /// Applies one stream item. Returns whether anything visible changed.
    pub fn apply(&mut self, item: &Value) -> bool {
        match item["kind"].as_str().unwrap_or_default() {
            // Repository enrichment carries only the affected projects.
            "snapshot" if item["resolvedRepositoryIdentityRoots"].is_array() => {
                let projects = list::<Project>(&item["snapshot"]["projects"]);
                let changed = !projects.is_empty();
                for project in projects {
                    upsert(&mut self.projects, project, |p| &p.id);
                }
                changed
            }
            "snapshot" => {
                let snap = &item["snapshot"];
                self.projects = list(&snap["projects"]);
                self.threads = list(&snap["threads"]);
                self.ready = true;
                self.sort();
                true
            }
            "synchronized" => !std::mem::replace(&mut self.ready, true),
            "project.updated" => match decode::<Project>(&item["project"]) {
                Some(p) => {
                    upsert(&mut self.projects, p, |p| &p.id);
                    true
                }
                None => false,
            },
            "project.removed" => {
                let id = item["projectId"].as_str().unwrap_or_default();
                remove(&mut self.projects, id, |p| &p.id)
            }
            "thread.updated" => match decode::<ThreadSummary>(&item["thread"]) {
                Some(t) if item["location"] == "archive" => self.remove_thread(&t.id),
                Some(t) => {
                    upsert(&mut self.threads, t, |t| &t.id);
                    self.sort();
                    true
                }
                None => false,
            },
            "thread.removed" => {
                let id = item["threadId"].as_str().unwrap_or_default();
                self.remove_thread(id)
            }
            _ => false,
        }
    }

    /// Top-level threads: waiting on you first, then the most recently updated.
    pub fn inbox(&self) -> impl Iterator<Item = &ThreadSummary> {
        self.threads
            .iter()
            .filter(|t| !t.is_child() && t.archived_at.is_none())
    }

    pub fn named_projects(&self) -> impl Iterator<Item = &Project> {
        self.projects.iter().filter(|p| {
            p.archived_at.is_none() && !p.title.trim().eq_ignore_ascii_case("No Project")
        })
    }

    pub fn project(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    fn remove_thread(&mut self, id: &str) -> bool {
        let changed = remove(&mut self.threads, id, |t| &t.id);
        if changed {
            self.sort();
        }
        changed
    }

    fn sort(&mut self) {
        // Show a subagent request on its first listed ancestor, as the T3 sidebar does.
        let by_id: std::collections::HashMap<_, _> = self
            .threads
            .iter()
            .enumerate()
            .map(|(i, t)| (t.id.as_str(), i))
            .collect();
        let mut requests = vec![None; self.threads.len()];
        for t in self.threads.iter().filter(|t| {
            t.is_child() && t.pending_runtime_request.is_some() && t.archived_at.is_none()
        }) {
            let mut parent = t.lineage.parent_thread_id.as_deref();
            for _ in 0..self.threads.len() {
                let Some(&i) = parent.and_then(|id| by_id.get(id)) else {
                    break;
                };
                let row = &self.threads[i];
                if !row.is_child() {
                    requests[i].get_or_insert_with(|| t.id.clone());
                    break;
                }
                parent = row.lineage.parent_thread_id.as_deref();
            }
        }
        for (row, request) in self.threads.iter_mut().zip(requests) {
            row.requesting_child = request;
        }

        self.threads.sort_by(|a, b| {
            b.needs_you()
                .cmp(&a.needs_you())
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
    }
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Run {
    pub id: String,
    pub ordinal: i64,
    pub status: String,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RuntimeRequest {
    pub id: String,
    /// `command`, `file-change`, `user_input`, ...
    pub kind: String,
    /// `pending`, `resolved`, `expired`, `cancelled`.
    pub status: String,
    pub decision: Option<String>,
}

/// The provider's own id for an item. An approval carries the id of the
/// command, edit or tool call it asks about.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct NativeRef {
    pub native_id: String,
}

/// Commands send `input` as text. Other tools send their arguments as JSON,
/// shown one `name: value` per line.
fn text<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let plain = |v: &Value| match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    Ok(match Value::deserialize(d)? {
        Value::Null => None,
        Value::Object(map) => Some(
            map.iter()
                .map(|(name, v)| format!("{name}: {}", plain(v)))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        other => Some(plain(&other)),
    })
}

/// One entry in a thread's transcript.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Item {
    pub id: String,
    pub thread_id: String,
    pub run_id: Option<String>,
    pub ordinal: i64,
    /// `user_message`, `assistant_message`, `reasoning`, `command_execution`,
    /// `file_change`, `approval_request`, `user_input_request`, `checkpoint`, ...
    #[serde(rename = "type")]
    pub kind: String,
    pub status: String,
    pub title: Option<String>,
    pub text: Option<String>,
    pub streaming: Option<bool>,
    /// Commands: what ran. Other tools: their arguments.
    #[serde(deserialize_with = "text")]
    pub input: Option<String>,
    pub exit_code: Option<i64>,
    pub tool_name: Option<String>,
    /// File changes.
    pub file_name: Option<String>,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
    pub diff_str: Option<String>,
    pub native_item_ref: Option<NativeRef>,
    /// Approvals.
    pub request_id: Option<String>,
    pub request_kind: Option<String>,
    pub prompt: Option<String>,
    pub reason: Option<String>,
    pub parent_item_id: Option<String>,
}

/// One open thread: `orchestration.subscribeThread`.
#[derive(Debug, Clone, Default)]
pub struct Thread {
    pub id: String,
    pub title: String,
    pub items: Vec<Item>,
    pub runs: Vec<Run>,
    pub requests: Vec<RuntimeRequest>,
    pub sequence: u64,
    pub ready: bool,
}

impl Thread {
    pub fn new(id: &str) -> Thread {
        Thread {
            id: id.to_string(),
            ..Thread::default()
        }
    }

    pub fn apply(&mut self, item: &Value) -> bool {
        match item["kind"].as_str().unwrap_or_default() {
            "snapshot" => {
                let p = &item["projection"];
                self.title = p["thread"]["title"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                self.runs = list(&p["runs"]);
                self.requests = list(&p["runtimeRequests"]);
                let visible = p["visibleTurnItems"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                let local = list::<Item>(&p["turnItems"]);
                self.items = if visible.is_empty() {
                    local
                } else {
                    let mut items: Vec<Item> =
                        visible.iter().filter_map(|v| decode(&v["item"])).collect();
                    // A bounded snapshot keeps a pending request's row here
                    // once newer work has pushed it out of the visible window.
                    for item in local {
                        if item.request_id.is_some() && !items.iter().any(|i| i.id == item.id) {
                            items.push(item)
                        }
                    }
                    items
                };
                self.items
                    .retain(|i| i.thread_id == self.id || i.thread_id.is_empty());
                self.items.sort_by_key(|i| i.ordinal);
                self.sequence = item["snapshotSequence"].as_u64().unwrap_or(0);
                self.ready = true;
                true
            }
            "synchronized" => !std::mem::replace(&mut self.ready, true),
            "event" => {
                let seq = item["sequence"].as_u64().unwrap_or(0);
                if seq != 0 && seq <= self.sequence {
                    return false;
                }
                self.sequence = seq.max(self.sequence);
                self.apply_event(&item["event"])
            }
            _ => false,
        }
    }

    fn apply_event(&mut self, event: &Value) -> bool {
        let payload = &event["payload"];
        match event["type"].as_str().unwrap_or_default() {
            "turn-item.updated" => match decode::<Item>(payload) {
                Some(i) if i.thread_id == self.id || i.thread_id.is_empty() => {
                    upsert(&mut self.items, i, |i| &i.id);
                    self.items.sort_by_key(|i| i.ordinal);
                    true
                }
                _ => false,
            },
            "turn-item.removed" | "turn-item.deleted" => {
                let id = payload["id"]
                    .as_str()
                    .or(payload["itemId"].as_str())
                    .unwrap_or_default();
                remove(&mut self.items, id, |i| &i.id)
            }
            "run.created" | "run.updated" => match decode::<Run>(payload) {
                Some(r) => {
                    upsert(&mut self.runs, r, |r| &r.id);
                    true
                }
                None => false,
            },
            "runtime-request.updated" => match decode::<RuntimeRequest>(payload) {
                Some(r) => {
                    upsert(&mut self.requests, r, |r| &r.id);
                    true
                }
                None => false,
            },
            "thread.updated" | "thread.metadata.updated" => match payload["title"].as_str() {
                Some(t) if t != self.title => {
                    self.title = t.to_string();
                    true
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// Requests waiting for an answer, oldest first, each with the transcript
    /// entry that describes it.
    pub fn waiting(&self) -> Vec<(&RuntimeRequest, Option<&Item>)> {
        self.requests
            .iter()
            .filter(|r| r.status == "pending")
            .map(|r| {
                (
                    r,
                    self.items
                        .iter()
                        .rfind(|i| i.request_id.as_deref() == Some(r.id.as_str())),
                )
            })
            .collect()
    }

    /// Everything a pending request asks to do, for review before answering:
    /// its prompt, then the whole command, edit or tool call it is about, then
    /// the provider's reason. Some providers put only a summary such as
    /// "Ran command" in the prompt and the command itself on its own row.
    pub fn request_detail(&self, request: &Item) -> String {
        let native = request
            .native_item_ref
            .as_ref()
            .map(|r| r.native_id.as_str())
            .filter(|id| !id.is_empty());
        let subject = native.and_then(|id| {
            self.items.iter().rfind(|i| {
                i.request_id.is_none()
                    && i.native_item_ref
                        .as_ref()
                        .is_some_and(|r| r.native_id == id)
            })
        });
        fn own(s: &Option<String>) -> Option<&str> {
            s.as_deref().map(str::trim).filter(|s| !s.is_empty())
        }
        let mut parts: Vec<String> = Vec::new();
        if let Some(i) = subject {
            match i.kind.as_str() {
                "file_change" => {
                    if let Some(name) = own(&i.file_name) {
                        parts.push(format!(
                            "{name}  +{} -{}",
                            i.additions.unwrap_or(0),
                            i.deletions.unwrap_or(0)
                        ));
                    }
                    parts.extend(own(&i.diff_str).map(String::from));
                }
                "command_execution" => parts.extend(own(&i.input).map(String::from)),
                _ => {
                    parts.extend(own(&i.tool_name).map(String::from));
                    parts.extend(own(&i.input).map(String::from));
                }
            }
        }
        if let Some(prompt) = own(&request.prompt) {
            // "Ran command" over the command it summarises adds nothing, nor
            // does a prompt the row already spells out.
            let summary =
                !parts.is_empty() && subject.is_some_and(|i| own(&i.title) == Some(prompt));
            if !summary && !parts.iter().any(|p| p.contains(prompt)) {
                parts.retain(|p| !prompt.contains(p.as_str()));
                parts.insert(0, prompt.into());
            }
        }
        if parts.is_empty() {
            parts.extend(own(&request.title).map(String::from));
        }
        if let Some(reason) = own(&request.reason) {
            parts.push(format!("Reason: {reason}"));
        }
        parts.join("\n")
    }

    /// The run in progress, if any: the latest run that hasn't finished.
    pub fn active_run(&self) -> Option<&Run> {
        self.runs
            .iter()
            .filter(|r| {
                !matches!(
                    r.status.as_str(),
                    "completed" | "failed" | "cancelled" | "interrupted" | "rolled_back"
                )
            })
            .max_by_key(|r| r.ordinal)
    }
}

fn decode<T: for<'de> Deserialize<'de>>(v: &Value) -> Option<T> {
    if v.is_object() {
        T::deserialize(v).ok()
    } else {
        None
    }
}

fn list<T: for<'de> Deserialize<'de>>(v: &Value) -> Vec<T> {
    v.as_array()
        .map(|a| a.iter().filter_map(decode).collect())
        .unwrap_or_default()
}

fn upsert<T>(items: &mut Vec<T>, item: T, key: impl Fn(&T) -> &String) {
    match items.iter().position(|i| key(i) == key(&item)) {
        Some(at) => items[at] = item,
        None => items.push(item),
    }
}

fn remove<T>(items: &mut Vec<T>, id: &str, key: impl Fn(&T) -> &String) -> bool {
    let before = items.len();
    items.retain(|i| key(i) != id);
    items.len() != before
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn shell_snapshot() -> Value {
        json!({"kind":"snapshot","snapshot":{"schemaVersion":2,"projects":[{"id":"p1","title":"zerodeck","workspaceRoot":"/src/zerodeck","extra":1}],
        "threads":[
            {"id":"t1","projectId":"p1","title":"old","status":"completed","updatedAt":"2026-11-29T10:00:00Z","lineage":{"parentThreadId":null}},
            {"id":"t2","projectId":"p1","title":"asks","status":"running","activeRunId":"r","updatedAt":"2026-11-29T09:00:00Z","pendingRuntimeRequest":{"id":"q","kind":"command","createdAt":"x"}},
            {"id":"t3","projectId":"p1","title":"child","status":"running","updatedAt":"2026-11-29T11:00:00Z","lineage":{"parentThreadId":"t1"}}
        ]}})
    }

    #[test]
    fn shell_orders_the_inbox() {
        let mut s = Shell::default();
        assert!(s.apply(&shell_snapshot()));
        let ids: Vec<_> = s.inbox().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["t2", "t1"]);
        assert!(s.threads.iter().find(|t| t.id == "t2").unwrap().is_busy());
        assert_eq!(s.project("p1").unwrap().title, "zerodeck");

        assert!(s.apply(&json!({"kind":"thread.updated","sequence":3,"location":"active","thread":{"id":"t4","projectId":"p1","title":"new","status":"idle","updatedAt":"2026-11-29T12:00:00Z"}})));
        assert_eq!(
            s.inbox().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["t2", "t4", "t1"]
        );
        assert!(s.apply(&json!({"kind":"thread.updated","sequence":4,"location":"archive","thread":{"id":"t4","projectId":"p1","title":"new"}})));
        assert!(s.apply(
            &json!({"kind":"thread.removed","sequence":5,"location":"active","threadId":"t1"})
        ));
        assert_eq!(s.inbox().count(), 1);
        assert!(!s.apply(&json!({"kind":"something-new"})));
    }

    #[test]
    fn enrichment_preserves_threads_and_unrelated_projects() {
        let mut s = Shell::default();
        s.apply(&shell_snapshot());
        s.apply(&json!({"kind":"project.updated","project":{"id":"p2","title":"other"}}));
        let threads = s.threads.clone();
        s.apply(&json!({
            "kind":"snapshot",
            "resolvedRepositoryIdentityRoots":["/src/zerodeck"],
            "snapshot":{"projects":[{"id":"p1","title":"updated","workspaceRoot":"/src/zerodeck"}],
                        "threads":[], "archivedThreads":[]}
        }));
        assert_eq!(s.threads, threads);
        assert_eq!(s.project("p1").unwrap().title, "updated");
        assert_eq!(s.project("p2").unwrap().title, "other");
        s.apply(&json!({"kind":"snapshot","snapshot":{"projects":[],"threads":[]}}));
        assert!(s.projects.is_empty() && s.threads.is_empty());
    }

    #[test]
    fn thread_tracks_items_and_approvals() {
        let mut t = Thread::new("T");
        t.apply(&json!({"kind":"snapshot","snapshotSequence":49,"projection":{"thread":{"title":"probe"},
            "runs":[{"id":"r1","ordinal":1,"status":"completed"}],"runtimeRequests":[],
            "visibleTurnItems":[{"visibility":"local","item":{"id":"i1","threadId":"T","ordinal":1000001,"type":"user_message","status":"completed","text":"hi"}},
                                {"visibility":"local","item":{"id":"i2","threadId":"T","ordinal":1000004,"type":"assistant_message","status":"completed","text":"hello"}}]}}));
        assert_eq!(
            (t.title.as_str(), t.items.len(), t.sequence),
            ("probe", 2, 49)
        );
        assert!(t.active_run().is_none());

        let ev = |seq: u64, ty: &str, payload: Value| json!({"kind":"event","sequence":seq,"event":{"type":ty,"threadId":"T","payload":payload}});
        assert!(t.apply(&ev(
            52,
            "run.created",
            json!({"id":"r2","ordinal":2,"status":"running"})
        )));
        assert_eq!(t.active_run().unwrap().id, "r2");
        t.apply(&ev(53, "turn-item.updated", json!({"id":"i3","threadId":"T","ordinal":2000003,"type":"file_change","status":"running","fileName":"/w/hello.txt"})));
        t.apply(&ev(
            54,
            "runtime-request.updated",
            json!({"id":"q1","kind":"file-change","status":"pending"}),
        ));
        t.apply(&ev(55, "turn-item.updated", json!({"id":"i4","threadId":"T","ordinal":2000004,"type":"approval_request","status":"waiting","requestId":"q1","requestKind":"file-change","prompt":"hello.txt"})));
        let w = t.waiting();
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].1.unwrap().prompt.as_deref(), Some("hello.txt"));
        // Replays of old events are ignored.
        assert!(!t.apply(&ev(
            54,
            "runtime-request.updated",
            json!({"id":"q1","kind":"file-change","status":"pending"})
        )));
        t.apply(&ev(
            56,
            "runtime-request.updated",
            json!({"id":"q1","kind":"file-change","status":"resolved","decision":"accept"}),
        ));
        assert!(t.waiting().is_empty());
        // Streaming text replaces the item in place.
        t.apply(&ev(57, "turn-item.updated", json!({"id":"i5","threadId":"T","ordinal":2000005,"type":"assistant_message","status":"running","text":"do","streaming":true})));
        t.apply(&ev(58, "turn-item.updated", json!({"id":"i5","threadId":"T","ordinal":2000005,"type":"assistant_message","status":"completed","text":"done","streaming":false})));
        assert_eq!(t.items.last().unwrap().text.as_deref(), Some("done"));
        assert_eq!(t.items.len(), 5);
        // Tool arguments arrive as JSON, not text, and still decode.
        assert!(t.apply(&ev(59, "turn-item.updated", json!({"id":"d1","threadId":"T","ordinal":2000006,"type":"dynamic_tool","toolName":"Read","input":{"path":"/w/a","limit":2}}))));
        assert_eq!(
            t.items.last().unwrap().input.as_deref(),
            Some("limit: 2\npath: /w/a")
        );
        // Items from other threads (a child's stream) stay out.
        assert!(!t.apply(&ev(
            60,
            "turn-item.updated",
            json!({"id":"c1","threadId":"CHILD","ordinal":1,"type":"assistant_message"})
        )));
    }

    #[test]
    fn approvals_show_the_whole_command() {
        let native = |id: &str| json!({"driver":"x","nativeId":id,"strength":"weak"});
        let mut t = Thread::new("T");
        // The request's row sits outside the visible window of a bounded snapshot.
        t.apply(&json!({"kind":"snapshot","snapshotSequence":1,"projection":{
            "runtimeRequests":[{"id":"q1","kind":"command","status":"pending"}],
            "visibleTurnItems":[
                {"item":{"id":"c1","threadId":"T","ordinal":1,"type":"command_execution","title":"Ran command",
                         "input":"hostname; cat ~/.ssh/config","nativeItemRef":native("call-1")}}],
            "turnItems":[
                {"id":"c1","threadId":"T","ordinal":1,"type":"command_execution","input":"hostname; cat ~/.ssh/config"},
                {"id":"a1","threadId":"T","ordinal":2,"type":"approval_request","requestId":"q1","requestKind":"command",
                 "prompt":"Ran command","reason":"Outside the workspace","nativeItemRef":native("call-1")}]}}));
        assert_eq!(t.items.len(), 2);
        let detail = |t: &Thread| t.request_detail(t.waiting()[0].1.unwrap());
        // The provider's summary gives way to the command on the linked row.
        assert_eq!(
            detail(&t),
            "hostname; cat ~/.ssh/config\nReason: Outside the workspace"
        );
        let ev = |seq: u64, payload: Value| json!({"kind":"event","sequence":seq,"event":{"type":"turn-item.updated","payload":payload}});
        // A prompt that is the command shows once, with or without its row.
        t.apply(&ev(
            2,
            json!({"id":"a1","threadId":"T","ordinal":2,"type":"approval_request","requestId":"q1",
            "prompt":"hostname; cat ~/.ssh/config","nativeItemRef":native("call-1")}),
        ));
        assert_eq!(detail(&t), "hostname; cat ~/.ssh/config");
        t.apply(&ev(
            3,
            json!({"id":"a1","threadId":"T","ordinal":2,"type":"approval_request","requestId":"q1",
            "prompt":"make test\nmake install","nativeItemRef":native("permission-7")}),
        ));
        assert_eq!(detail(&t), "make test\nmake install");
        // Another tool: the prompt, then the tool and its arguments.
        t.apply(&ev(4, json!({"id":"d1","threadId":"T","ordinal":3,"type":"dynamic_tool","toolName":"t3.configure",
            "input":{"mode":"auto"},"nativeItemRef":native("call-2")})));
        t.apply(&ev(
            5,
            json!({"id":"a1","threadId":"T","ordinal":4,"type":"approval_request","requestId":"q1",
            "prompt":"Run t3_configure","nativeItemRef":native("call-2")}),
        ));
        assert_eq!(detail(&t), "Run t3_configure\nt3.configure\nmode: auto");
        // An edit: the file and its diff.
        t.apply(&ev(
            6,
            json!({"id":"f1","threadId":"T","ordinal":5,"type":"file_change","fileName":"src/a.rs",
            "additions":1,"deletions":1,"diffStr":"-old\n+new","nativeItemRef":native("call-3")}),
        ));
        t.apply(&ev(
            7,
            json!({"id":"a1","threadId":"T","ordinal":6,"type":"approval_request","requestId":"q1",
            "prompt":"src/a.rs","nativeItemRef":native("call-3")}),
        ));
        assert_eq!(detail(&t), "src/a.rs  +1 -1\n-old\n+new");
    }
}
