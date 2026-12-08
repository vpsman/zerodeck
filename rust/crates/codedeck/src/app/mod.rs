mod draw;
mod inbox;
mod settings;
use settings::{Menu, Settings};
mod voice;
use inbox::{FILTERS, Favourite, Preferences, group, utc};
mod fixtures;
mod runtime;
pub use fixtures::screenshots;
pub use runtime::run;

use codedeck::{
    Event, Host, Session, Store,
    commands::{self, Decision},
    model::{Item, RuntimeRequest, Shell, Thread},
    session::Waker,
};
use input::{Key, Press};
use serde_json::Value;
use std::{
    io,
    sync::mpsc::{self, Receiver},
};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Screen {
    #[default]
    Servers,
    Pair,
    Inbox,
    Thread,
    Projects,
    FirstMessage,
    Environment,
    ProjectForm,
    Key,
    Archived,
    Actions,
}
struct Link {
    session: Session,
    events: Receiver<Event>,
    shell: u64,
    thread: Option<u64>,
}
enum Action {
    Message,
    Approval,
    Stop,
    Launch(String),
    Scratch,
    Model,
    Config,
    Refs,
    SettingSaved,
    BranchSwitched(String),
    LaunchAfterSwitch(String, Value),
    WorktreeCreated,
    Created,
    Organized,
    ArchiveList,
    Restored,
}

#[derive(Default)]
struct App {
    prefs: Preferences,
    focus: usize,
    menu: Option<Menu>,
    settings: Settings,
    scratch: bool,
    recording: Option<voice::Recording>,
    transcript: String,
    recording_label: String,
    screen: Screen,
    root: std::path::PathBuf,
    active: usize,
    others: std::collections::BTreeMap<usize, (Option<Link>, Shell, String)>,
    archived: Vec<codedeck::model::ThreadSummary>,
    public_key: String,
    key_rx: Option<Receiver<io::Result<String>>>,
    add_rx: Option<Receiver<io::Result<()>>>,
    wake: Option<Waker>,
    hosts: Vec<Host>,
    shell: Shell,
    thread: Thread,
    link: Option<Link>,
    selected: usize,
    project: String,
    draft: String,
    cursor_tail: usize,
    url: String,
    code: String,
    code_field: bool,
    pending: Option<(u64, Action)>,
    dismissed: Vec<String>,
    approval_offset: usize,
    /// How many lines of a request fit on screen, for paging through it.
    approval_page: usize,
    /// Each environment's models, as last fetched.
    configs: std::collections::BTreeMap<usize, Value>,
    /// A model list on its way, fetched without holding up the keyboard.
    config_call: Option<(usize, u64)>,
    top: Option<usize>,
    tail: usize,
    status: String,
    notice: String,
}
impl App {
    fn start_links(&mut self, wake: &Waker) -> io::Result<()> {
        self.others.clear();
        self.configs.clear();
        self.config_call = None;
        self.active = 0;
        self.link = None;
        self.shell = Shell::default();
        for (i, host) in self.hosts.iter().enumerate() {
            let (session, events) = Session::start(host.clone(), wake.clone())?;
            let (method, payload) = commands::subscribe_shell();
            let shell = session.subscribe(method, payload);
            let link = Some(Link {
                session,
                events,
                shell,
                thread: None,
            });
            if i == 0 {
                self.link = link;
                self.status = "Connecting".into();
            } else {
                self.others
                    .insert(i, (link, Shell::default(), "Connecting".into()));
            }
        }
        Ok(())
    }
    fn activate(&mut self, i: usize) {
        if let Some((link, shell, status)) = self.others.remove(&i) {
            let old = (
                std::mem::replace(&mut self.link, link),
                std::mem::replace(&mut self.shell, shell),
                std::mem::replace(&mut self.status, status),
            );
            self.others.insert(self.active, old);
            self.active = i;
        }
    }
    fn all_rows(&self) -> Vec<(usize, &codedeck::model::ThreadSummary)> {
        let mut rows: Vec<_> = self.shell.inbox().map(|t| (self.active, t)).collect();
        for (i, (_, shell, _)) in &self.others {
            rows.extend(shell.inbox().map(|t| (*i, t)));
        }
        rows.sort_by(|a, b| {
            b.1.pinned_at
                .is_some()
                .cmp(&a.1.pinned_at.is_some())
                .then_with(|| b.1.updated_at.cmp(&a.1.updated_at))
                .then(a.0.cmp(&b.0))
                .then(a.1.id.cmp(&b.1.id))
        });
        rows
    }
    fn inbox(&self) -> Vec<(usize, &codedeck::model::ThreadSummary)> {
        let now = utc(codedeck::auth::now());
        self.all_rows()
            .into_iter()
            .filter(|(_, t)| group(t, &now) == self.prefs.filter)
            .collect()
    }
    fn approval(&self) -> Option<(&RuntimeRequest, Option<&Item>)> {
        self.thread
            .waiting()
            .into_iter()
            .find(|(r, _)| !self.dismissed.contains(&r.id))
    }
    fn enter(&mut self, s: Screen) {
        if s == Screen::FirstMessage || self.draft.is_empty() {
            self.cursor_tail = 0;
        }
        if matches!(self.screen, Screen::Thread | Screen::Actions)
            && !matches!(s, Screen::Thread | Screen::Actions)
        {
            self.unsubscribe_thread();
        }
        self.menu = None;
        self.screen = s;
        self.selected = 0;
        self.notice.clear();
        if s == Screen::FirstMessage {
            self.fetch_models();
        }
    }
    fn unsubscribe_thread(&mut self) {
        if let Some(link) = &mut self.link
            && let Some(id) = link.thread.take()
        {
            link.session.unsubscribe(id);
        }
    }
    fn open_thread(&mut self, id: &str) {
        self.unsubscribe_thread();
        let Some(link) = &mut self.link else { return };
        let (m, p) = commands::subscribe_thread(id);
        link.thread = Some(link.session.subscribe(m, p));
        self.thread = Thread::new(id);
        self.dismissed.clear();
        self.approval_offset = 0;
        self.top = None;
        self.draft.clear();
        self.enter(Screen::Thread);
    }
    fn call(&mut self, request: (&str, Value), action: Action) {
        if self.pending.is_none()
            && let Some(link) = &self.link
        {
            if !self.status.is_empty() {
                self.notice = "Environment unavailable".into();
                return;
            }
            self.pending = Some((link.session.call(request.0, request.1), action));
            self.notice = "Waiting for environment".into();
        }
    }
    fn event(&mut self, e: Event) {
        let Some(link) = &self.link else { return };
        match e {
            Event::Connected => self.status.clear(),
            Event::Disconnected { reason, paired } => {
                self.status = if paired {
                    format!("Offline: {reason}")
                } else {
                    "Pair again".into()
                };
                if self.screen == Screen::FirstMessage
                    && self.scratch
                    && self
                        .pending
                        .as_ref()
                        .is_some_and(|(_, a)| matches!(a, Action::Model | Action::Launch(_)))
                {
                    self.project.clear();
                }
                if self.pending.take().is_some() {
                    self.notice = "Connection lost; check thread before retrying".into()
                }
            }
            Event::Item { sub, value } if sub == link.shell => {
                self.shell.apply(&value);
            }
            Event::Item { sub, value } if Some(sub) == link.thread => {
                self.thread.apply(&value);
            }
            Event::SubscriptionFailed { error, .. } => self.notice = error.to_string(),
            Event::Reply { call, result }
                if self
                    .config_call
                    .is_some_and(|(host, id)| id == call && host == self.active) =>
            {
                self.config_call = None;
                if let Ok(config) = result {
                    self.configs.insert(self.active, config);
                }
            }
            Event::Reply { call, result }
                if self.pending.as_ref().is_some_and(|(id, _)| *id == call) =>
            {
                let (_, action) = self.pending.take().unwrap();
                self.notice.clear();
                match result {
                    Err(e) => {
                        if self.screen == Screen::FirstMessage
                            && self.scratch
                            && matches!(action, Action::Model | Action::Scratch | Action::Launch(_))
                        {
                            self.project.clear();
                        }
                        if matches!(action, Action::SettingSaved) {
                            // Show what the thread really has.
                            self.open_settings();
                        }
                        self.notice = e.to_string();
                    }
                    Ok(value) => match action {
                        Action::Scratch => {
                            if let Some(id) = value["projectId"].as_str() {
                                self.project = id.into();
                                self.call(
                                    ("server.getConfig", serde_json::json!({})),
                                    Action::Model,
                                );
                            }
                        }
                        Action::Config => self.config_loaded(value),
                        Action::Refs => self.refs_loaded(value),
                        // The thread list may not have the change yet; the menu shows
                        // what was saved.
                        Action::SettingSaved => self.settings_menu(),
                        Action::BranchSwitched(branch) => self.save_workspace(
                            self.settings.workspace["worktreePath"].clone(),
                            &branch,
                        ),
                        Action::WorktreeCreated => {
                            let tree = &value["worktree"];
                            if let (Some(path), Some(branch)) =
                                (tree["path"].as_str(), tree["refName"].as_str())
                            {
                                self.save_workspace(path.into(), branch);
                            } else {
                                self.notice = "Missing worktree in server reply".into();
                            }
                        }
                        Action::LaunchAfterSwitch(id, payload) => {
                            self.settings.switch_on_launch = None;
                            self.call((commands::LAUNCH_THREAD, payload), Action::Launch(id));
                        }
                        Action::Model => {
                            self.configs.insert(self.active, value.clone());
                            if !self.settings.model.is_null()
                                && !Self::offered(&value, &self.settings.model)
                            {
                                if self.scratch {
                                    self.project.clear();
                                }
                                self.notice =
                                    format!("{} is not on this environment", self.model_label());
                            } else if let Some(model) = commands::model(&value) {
                                let (id, (method, mut payload)) = commands::launch_thread(
                                    &self.project,
                                    &self.draft,
                                    Some(model),
                                    commands::DEFAULT_RUNTIME_MODE,
                                );
                                if !self.settings.model.is_null() {
                                    payload["modelSelection"] = self.settings.model.clone();
                                } else if let Some(model) = self.default_model(&value) {
                                    payload["modelSelection"] = model;
                                }
                                payload["workspaceStrategy"] = self.settings.workspace.clone();
                                payload["runtimeMode"] = self.settings.runtime.clone().into();
                                payload["interactionMode"] =
                                    self.settings.interaction.clone().into();
                                if let Some((cwd, branch)) = &self.settings.switch_on_launch {
                                    self.call(
                                        (
                                            "vcs.switchRef",
                                            serde_json::json!({"cwd":cwd,"refName":branch}),
                                        ),
                                        Action::LaunchAfterSwitch(id, payload),
                                    );
                                } else {
                                    self.call((method, payload), Action::Launch(id));
                                }
                            } else {
                                if self.scratch {
                                    self.project.clear();
                                }
                                self.notice = "No enabled provider model".into();
                            }
                        }
                        Action::Created => self.enter(Screen::Projects),
                        Action::Restored => self.enter(Screen::Inbox),
                        Action::ArchiveList => {
                            self.archived = serde_json::from_value(value["threads"].clone())
                                .unwrap_or_default();
                            self.enter(Screen::Archived);
                        }
                        Action::Message => {
                            self.draft.clear();
                            self.cursor_tail = 0;
                        }
                        Action::Launch(id) => {
                            self.prefs.environment = self.hosts[self.active].url.clone();
                            self.prefs.project = if self.scratch {
                                String::new()
                            } else {
                                self.project.clone()
                            };
                            self.open_thread(&id);
                            self.save_preferences();
                        }
                        Action::Organized => self.enter(Screen::Thread),
                        _ => {}
                    },
                }
            }
            _ => {}
        }
    }
    fn drain(&mut self, store: &Store) -> io::Result<()> {
        while let Some(update) = self
            .recording
            .as_ref()
            .and_then(|r| r.updates.try_recv().ok())
        {
            match update {
                voice::Update::Preview(s) => self.transcript = s,
                voice::Update::End(result) => {
                    self.recording = None;
                    self.recording_label.clear();
                    self.transcript.clear();
                    match result {
                        Ok(s) if s.trim().is_empty() => self.notice = "No speech detected".into(),
                        Ok(s) => self
                            .draft
                            .insert_str(self.draft.len() - self.cursor_tail, &s),
                        Err(e) => self.notice = e.to_string(),
                    }
                }
            }
        }
        let selection = (self.screen == Screen::Inbox && self.selected > 0)
            .then(|| {
                self.inbox()
                    .get(self.selected.saturating_sub(1))
                    .map(|(i, t)| (*i, t.id.clone()))
            })
            .flatten();
        for (link, shell, status) in self.others.values_mut() {
            if let Some(link) = link {
                while let Ok(e) = link.events.try_recv() {
                    match e {
                        Event::Connected => status.clear(),
                        Event::Disconnected { .. } => *status = "Offline".into(),
                        Event::Item { sub, value } if sub == link.shell => {
                            shell.apply(&value);
                        }
                        _ => {}
                    }
                }
            }
        }
        if let Some(result) = self.key_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.key_rx = None;
            match result {
                Ok(key) => self.public_key = key,
                Err(e) => self.notice = e.to_string(),
            }
        }
        if let Some(result) = self.add_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.add_rx = None;
            match result {
                Ok(()) => {
                    self.hosts = store.environments()?;
                    self.start_links(&self.wake.clone().unwrap())?;
                    self.enter(Screen::Inbox);
                }
                Err(e) => self.notice = e.to_string(),
            }
        }
        while let Some(e) = self.link.as_ref().and_then(|l| l.events.try_recv().ok()) {
            self.event(e)
        }
        if let Some((i, id)) = selection
            && let Some(index) = self.inbox().iter().position(|(j, t)| *j == i && t.id == id)
        {
            self.selected = index + 1;
        }
        if self.screen == Screen::Inbox {
            self.selected = self.selected.min(self.inbox().len());
        }
        Ok(())
    }
    /// Open the list behind a row of the new-thread screen.
    fn open_row(&mut self, row: usize) {
        self.focus = row;
        match row {
            1 => self.project_menu(),
            2 => self.environment_menu(),
            3 => self.model_menu(),
            _ => self.open_settings(),
        }
    }
    fn edit_draft(&mut self, k: Key) {
        let pos = self.draft.len() - self.cursor_tail;
        let prev = self.draft[..pos]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(pos);
        let next = self.draft[pos..].chars().next().map_or(0, char::len_utf8);
        match k {
            Key::Text(c) => self.draft.insert(pos, c),
            Key::Backspace => self.draft.replace_range(prev..pos, ""),
            Key::Left => self.cursor_tail += pos - prev,
            Key::Right => self.cursor_tail -= next,
            _ => {}
        }
    }
    fn key(&mut self, press: Press, waker: &Waker) -> io::Result<bool> {
        let mut k = press.key;
        if self.recording.is_some() {
            return Ok(true);
        }
        if self.menu.is_some() {
            if self.pending.is_none() {
                self.menu_key(k.menu_arrow(), press.mods.shift);
            }
            return Ok(true);
        }
        if k == Key::FnEnter
            && self.pending.is_none()
            && ((self.screen == Screen::Thread && self.approval().is_none())
                || (self.screen == Screen::FirstMessage && self.focus == 0))
        {
            if let Some(host) = self.link.as_ref().and_then(|l| l.session.voice_host()) {
                self.recording = Some(voice::Recording::start(host, waker.clone()));
                self.recording_label = "Recording".into();
                self.notice.clear();
            } else {
                self.notice = "Voice needs an online environment".into();
            }
            return Ok(true);
        }
        if k == Key::Modifier {
            return Ok(true);
        }
        if self.add_rx.is_some() || self.pending.is_some() {
            return Ok(true);
        }
        self.notice.clear();
        let approval = self.screen == Screen::Thread && self.approval().is_some();
        if matches!(k, Key::Text('n' | 'N'))
            && (approval
                || (self.screen == Screen::FirstMessage && self.focus != 0)
                || !matches!(
                    self.screen,
                    Screen::Thread | Screen::FirstMessage | Screen::Pair | Screen::ProjectForm
                ))
        {
            self.new_thread();
            return Ok(true);
        }
        if approval
            || self.screen == Screen::Actions
            || (self.screen == Screen::FirstMessage && self.focus > 0)
            || matches!(
                self.screen,
                Screen::Servers
                    | Screen::Environment
                    | Screen::Archived
                    | Screen::Inbox
                    | Screen::Projects
            )
        {
            k = k.menu_arrow();
        }
        if approval {
            let id = self.approval().unwrap().0.id.clone();
            match k {
                Key::Escape => {
                    self.dismissed.push(id);
                    self.approval_offset = 0;
                }
                Key::Up => self.approval_offset = self.approval_offset.saturating_sub(1),
                Key::Down => self.approval_offset += 1,
                Key::PageUp => {
                    self.approval_offset = self.approval_offset.saturating_sub(self.approval_page)
                }
                Key::PageDown | Key::Text(' ') => self.approval_offset += self.approval_page,
                Key::Home => self.approval_offset = 0,
                Key::End => self.approval_offset = usize::MAX / 2,
                Key::Text(c) => {
                    if let Some(d) = Decision::parse(&match c.to_ascii_lowercase() {
                        'a' => "session".into(),
                        'd' => "decline".into(),
                        c => c.to_string(),
                    }) {
                        self.call(
                            commands::respond(&self.thread.id, &id, d, None),
                            Action::Approval,
                        );
                        self.approval_offset = 0;
                    }
                }
                _ => {}
            }
            return Ok(true);
        }
        if k == Key::Escape {
            match self.screen {
                Screen::Inbox => return Ok(false),
                Screen::Servers if self.hosts.is_empty() => return Ok(false),
                Screen::Servers | Screen::Environment | Screen::Archived => {
                    self.enter(Screen::Inbox)
                }
                Screen::Key | Screen::Pair => self.enter(Screen::Servers),
                Screen::ProjectForm => self.enter(Screen::Projects),
                Screen::Actions => self.enter(Screen::Thread),
                Screen::FirstMessage => self.enter(Screen::Inbox),
                Screen::Thread | Screen::Projects => {
                    self.enter(Screen::Inbox);
                }
            }
            return Ok(true);
        }
        let count = match self.screen {
            Screen::Servers => self.hosts.len() + 2,
            Screen::Environment => self.hosts.len(),
            Screen::Archived => self.archived.len(),
            Screen::Inbox => self.inbox().len() + 1,
            Screen::Actions => 6,
            Screen::Projects => self.shell.named_projects().count() + 1,
            _ => 0,
        };
        if count > 0 {
            self.selected = self.selected.min(count - 1);
            match k {
                Key::Up => self.selected = self.selected.saturating_sub(1),
                Key::Down => self.selected = (self.selected + 1).min(count - 1),
                _ => {}
            }
        }
        match self.screen {
            Screen::Servers if matches!(k, Key::Enter | Key::Right) => {
                if self.selected < self.hosts.len() {
                    self.activate(self.selected);
                    self.enter(Screen::Projects);
                } else if self.selected == self.hosts.len() {
                    self.url.clear();
                    self.code.clear();
                    self.code_field = false;
                    self.enter(Screen::Pair);
                } else {
                    self.enter(Screen::Key);
                    let (tx, rx) = mpsc::channel();
                    self.key_rx = Some(rx);
                    let root = self.root.clone();
                    let wake = waker.clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(codedeck::ssh::key(&root));
                        wake();
                    });
                }
            }
            Screen::Pair | Screen::ProjectForm => match k {
                Key::Tab => self.code_field = !self.code_field,
                Key::Enter if !self.code_field && self.code.is_empty() => self.code_field = true,
                Key::Enter if self.screen == Screen::Pair => {
                    let (tx, rx) = mpsc::channel();
                    self.add_rx = Some(rx);
                    let root = self.root.clone();
                    let name = self.url.clone();
                    let addresses = self.code.split_whitespace().map(String::from).collect();
                    let wake = waker.clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(codedeck::ssh::add(&root, &name, addresses, None));
                        wake();
                    });
                }
                Key::Enter => self.call(
                    commands::create_project(&self.code, &self.url),
                    Action::Created,
                ),
                _ => edit(
                    if self.code_field {
                        &mut self.code
                    } else {
                        &mut self.url
                    },
                    k,
                ),
            },
            Screen::Environment if matches!(k, Key::Enter | Key::Right) => {
                self.activate(self.selected);
                self.enter(Screen::Projects);
            }
            Screen::Inbox => match k {
                Key::Text('e' | 'E') => self.enter(Screen::Servers),
                Key::Left | Key::Right => {
                    self.prefs.filter =
                        (self.prefs.filter + if k == Key::Right { 1 } else { 4 }) % 5;
                    self.selected = 0;
                    self.save_preferences();
                }
                Key::Enter if self.selected == 0 => self.new_thread(),
                Key::Enter => {
                    let chosen = self
                        .inbox()
                        .get(self.selected.saturating_sub(1))
                        .map(|(i, t)| {
                            (
                                *i,
                                if self.prefs.filter == 0 && t.pending_runtime_request.is_none() {
                                    t.requesting_child.as_ref().unwrap_or(&t.id).clone()
                                } else {
                                    t.id.clone()
                                },
                            )
                        });
                    if let Some((i, id)) = chosen {
                        self.activate(i);
                        self.open_thread(&id);
                    }
                }
                _ => {}
            },
            Screen::Archived if matches!(k, Key::Right | Key::Enter) => {
                if let Some(t) = self.archived.get(self.selected) {
                    self.call(commands::archive(&t.id, false), Action::Restored);
                }
            }
            Screen::Projects if matches!(k, Key::Text('p' | 'P')) => {
                self.url.clear();
                self.code.clear();
                self.code_field = false;
                self.enter(Screen::ProjectForm);
            }
            Screen::Projects if matches!(k, Key::Text('a' | 'A')) => self.call(
                (
                    "orchestration.getArchivedShellSnapshot",
                    serde_json::json!({}),
                ),
                Action::ArchiveList,
            ),
            Screen::Projects if matches!(k, Key::Right | Key::Enter) => {
                self.settings = Settings::default();
                self.scratch = false;
                if self.selected == 0 {
                    self.project.clear();
                    self.focus = 0;
                    self.draft.clear();
                    self.enter(Screen::FirstMessage);
                    self.environment_menu();
                    return Ok(true);
                }
                let project = self
                    .shell
                    .named_projects()
                    .nth(self.selected - 1)
                    .map(|p| p.id.clone());
                if let Some(id) = project {
                    self.focus = 0;
                    self.project = id;
                    self.draft.clear();
                    self.enter(Screen::FirstMessage);
                }
            }
            Screen::FirstMessage if k == Key::Tab => {
                self.focus = (self.focus + if press.mods.shift { 4 } else { 1 }) % 5
            }
            // The rows sit above the message: Up reaches them, Down returns.
            Screen::FirstMessage if self.focus == 0 && k == Key::Up => self.focus = 4,
            Screen::FirstMessage if self.focus > 0 && k == Key::Up => {
                self.focus = (self.focus - 1).max(1)
            }
            Screen::FirstMessage if self.focus > 0 && k == Key::Down => {
                self.focus = (self.focus + 1) % 5
            }
            Screen::FirstMessage if self.focus > 0 && matches!(k, Key::Right | Key::Left) => {
                self.cycle(k == Key::Right)
            }
            Screen::FirstMessage if self.focus > 0 && k == Key::Enter => self.open_row(self.focus),
            Screen::FirstMessage if self.focus > 0 => {}
            Screen::FirstMessage
                if press.mods.ctrl && matches!(k, Key::Text('p' | 'e' | 'm' | 't')) =>
            {
                self.open_row(match k {
                    Key::Text('p') => 1,
                    Key::Text('e') => 2,
                    Key::Text('m') => 3,
                    _ => 4,
                })
            }
            Screen::FirstMessage if k == Key::Enter && !self.draft.trim().is_empty() => {
                self.scratch = self.project.is_empty();
                if self.scratch {
                    self.call(
                        ("projects.ensureScratch", serde_json::json!({})),
                        Action::Scratch,
                    );
                } else {
                    self.call(("server.getConfig", serde_json::json!({})), Action::Model);
                }
            }
            Screen::Actions if k == Key::Enter => {
                let settled = self.shell.threads.iter().any(|t| {
                    t.id == self.thread.id && t.settled_override.as_deref() == Some("settled")
                });
                match self.selected {
                    0 => self.open_settings(),
                    1 => self.organize(
                        if settled {
                            "thread.unsettle"
                        } else {
                            "thread.settle"
                        },
                        0,
                    ),
                    2 => self.organize("thread.snooze", 3600),
                    3 => self.organize("thread.snooze", 86400),
                    4 => self.organize("thread.snooze", 604800),
                    _ => self.organize("thread.unsnooze", 0),
                }
            }
            Screen::Thread => match k {
                Key::Tab => self.enter(Screen::Actions),
                Key::Text('a') if press.mods.ctrl => {
                    self.call(commands::archive(&self.thread.id, true), Action::Restored)
                }
                Key::Text('k') if press.mods.ctrl => {
                    if let Some(r) = self.thread.active_run() {
                        self.call(commands::interrupt(&self.thread.id, &r.id), Action::Stop)
                    }
                }
                Key::Enter if !self.draft.trim().is_empty() => self.call(
                    commands::send_message(&self.thread.id, &self.draft),
                    Action::Message,
                ),
                Key::Up | Key::PageUp => {
                    self.top = Some(
                        self.top
                            .unwrap_or(self.tail)
                            .saturating_sub(if k == Key::Up { 1 } else { 7 }),
                    )
                }
                Key::Down | Key::PageDown => {
                    let n = self.top.unwrap_or(self.tail) + if k == Key::Down { 1 } else { 7 };
                    self.top = (n < self.tail).then_some(n);
                }
                Key::End => self.top = None,
                _ => self.edit_draft(k),
            },
            Screen::FirstMessage => self.edit_draft(k),
            _ => {}
        }
        Ok(true)
    }
}
fn edit(field: &mut String, k: Key) {
    match k {
        Key::Text(c) => field.push(c),
        Key::Backspace => {
            field.pop();
        }
        _ => {}
    }
}
