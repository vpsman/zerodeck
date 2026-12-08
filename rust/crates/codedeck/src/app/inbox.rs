use super::*;
use codedeck::model::ThreadSummary;
use serde::{Deserialize, Serialize};

/// A starred model. `name` is what the server called it when it was starred,
/// for showing it before an environment has sent its model list.
#[derive(Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Favourite {
    pub instance: String,
    pub model: String,
    pub name: String,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Preferences {
    pub filter: usize,
    pub environment: String,
    pub project: String,
    /// Starred models in the user's order.
    pub models: Vec<Favourite>,
    /// The starred model new threads use where the environment offers it,
    /// set by D in the model list. Without it they use the first starred.
    pub default_model: Option<Favourite>,
}
pub(super) const FILTERS: [&str; 5] = ["Needs you", "Working", "Done", "Snoozed", "Settled"];

/// T3 emits UTC timestamps with milliseconds. Compare at second precision.
pub(super) fn utc(seconds: u64) -> String {
    let seconds = seconds as libc::time_t;
    let mut t = unsafe { std::mem::zeroed() };
    unsafe { libc::gmtime_r(&seconds, &mut t) };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z",
        t.tm_year + 1900,
        t.tm_mon + 1,
        t.tm_mday,
        t.tm_hour,
        t.tm_min,
        t.tm_sec
    )
}
pub(super) fn group(t: &ThreadSummary, now: &str) -> usize {
    let question_precedes_snooze = t.pending_runtime_request.as_ref().is_some_and(|r| {
        r.kind == "user_input"
            && r.created_at
                .as_ref()
                .zip(t.snoozed_at.as_ref())
                .is_some_and(|(q, s)| q <= s)
    });
    let fresh_failure = t.status == "failed"
        && t.latest_run_completed_at
            .as_ref()
            .is_some_and(|end| t.snoozed_at.as_ref().is_none_or(|start| end > start));
    if !fresh_failure
        && t.snoozed_until.as_deref().is_some_and(|until| until > now)
        && t.requesting_child.is_none()
        && t.pending_guest_message_count == 0
        && (!t.needs_you() || question_precedes_snooze)
    {
        3
    } else if t.settled_override.as_deref() == Some("settled") {
        4
    } else if t.needs_you() {
        0
    } else if t.is_busy() {
        1
    } else {
        2
    }
}
impl App {
    pub(super) fn save_preferences(&mut self) {
        let tmp = self.root.join("preferences.tmp");
        if let Err(e) = std::fs::write(&tmp, serde_json::to_vec(&self.prefs).unwrap())
            .and_then(|_| std::fs::rename(tmp, self.root.join("preferences.json")))
        {
            self.notice = format!("Saving preferences: {e}");
        }
    }
    pub(super) fn destination(&self) -> (usize, String) {
        let i = self
            .hosts
            .iter()
            .position(|h| !self.prefs.environment.is_empty() && h.url == self.prefs.environment)
            .or_else(|| {
                (0..self.hosts.len()).find(|&i| {
                    if i == self.active {
                        self.status.is_empty()
                    } else {
                        self.others.get(&i).is_some_and(|v| v.2.is_empty())
                    }
                })
            })
            .unwrap_or(0);
        let shell = if i == self.active {
            Some(&self.shell)
        } else {
            self.others.get(&i).map(|v| &v.1)
        };
        if shell.is_some_and(|s| !s.ready)
            && self
                .hosts
                .get(i)
                .is_some_and(|h| h.url == self.prefs.environment)
        {
            return (i, self.prefs.project.clone());
        }
        let project = shell
            .and_then(|s| s.named_projects().find(|p| p.id == self.prefs.project))
            .filter(|_| self.hosts[i].url == self.prefs.environment);
        (i, project.map(|p| p.id.clone()).unwrap_or_default())
    }
    pub(super) fn new_thread(&mut self) {
        if self.hosts.is_empty() {
            self.enter(Screen::Servers);
            return;
        }
        let (i, id) = self.destination();
        self.unsubscribe_thread();
        self.activate(i);
        self.settings = Settings::default();
        self.project = id;
        self.draft.clear();
        self.focus = 0;
        self.enter(Screen::FirstMessage);
    }
    pub(super) fn organize(&mut self, kind: &str, duration: u64) {
        let mut payload =
            serde_json::json!({"type":kind,"commandId":commands::uuid(),"threadId":self.thread.id});
        if duration > 0 {
            payload["snoozedUntil"] = utc(codedeck::auth::now() + duration).into();
        }
        if matches!(kind, "thread.unsettle" | "thread.unsnooze") {
            payload["reason"] = "user".into();
        }
        self.call((commands::DISPATCH, payload), Action::Organized);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_new_question_wakes_a_snoozed_thread() {
        let now = utc(1000);
        let mut thread = ThreadSummary {
            snoozed_at: Some(utc(900)),
            snoozed_until: Some(utc(1200)),
            pending_runtime_request: Some(codedeck::model::PendingRequest {
                kind: "user_input".into(),
                created_at: Some(utc(800)),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(group(&thread, &now), 3);
        thread.pending_runtime_request.as_mut().unwrap().created_at = Some(utc(950));
        assert_eq!(group(&thread, &now), 0);
        thread.pending_runtime_request = None;
        assert_eq!(group(&thread, &utc(1200)), 2);
    }
}

#[cfg(test)]
mod navigation_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn filters_persist_and_new_thread_uses_first_online_host() {
        let root = std::env::temp_dir().join(commands::uuid());
        std::fs::create_dir(&root).unwrap();
        let host = |name: &str| Host {
            name: name.into(),
            url: name.into(),
            token: String::new(),
            expires: 0,
        };
        let mut app = App {
            screen: Screen::Inbox,
            root: root.clone(),
            status: "Offline".into(),
            hosts: vec![host("laptop"), host("lab")],
            ..App::default()
        };
        app.others
            .insert(1, (None, Shell::default(), String::new()));
        let wake: Waker = Arc::new(|| {});
        let press = |app: &mut App, key| {
            app.key(
                Press {
                    key,
                    mods: Default::default(),
                },
                &wake,
            )
            .unwrap();
        };
        press(&mut app, Key::Text('c'));
        let prefs: Preferences =
            serde_json::from_slice(&std::fs::read(root.join("preferences.json")).unwrap()).unwrap();
        assert_eq!(prefs.filter, 1);
        press(&mut app, Key::Text('n'));
        assert!(app.screen == Screen::FirstMessage && app.active == 1 && app.project.is_empty());
        for ch in "fzxc".chars() {
            press(&mut app, Key::Text(ch));
        }
        press(&mut app, Key::Left);
        press(&mut app, Key::Text('é'));
        assert_eq!(app.draft, "fzxéc");
        std::fs::remove_dir_all(root).unwrap();
    }
}
