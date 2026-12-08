use super::*;
use serde_json::json;

pub(super) struct Settings {
    pub model: Value,
    pub workspace: Value,
    pub runtime: String,
    pub interaction: String,
    config: Value,
    refs: Vec<Value>,
    root: String,
    pub switch_on_launch: Option<(String, String)>,
    /// The model list was opened from the new-thread screen, not from Thread
    /// settings: a pick or Esc returns there.
    direct: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            model: Value::Null,
            workspace: json!({"type":"root"}),
            runtime: commands::DEFAULT_RUNTIME_MODE.into(),
            interaction: "default".into(),
            config: Value::Null,
            refs: vec![],
            root: String::new(),
            switch_on_launch: None,
            direct: false,
        }
    }
}

pub(super) struct Menu {
    pub title: String,
    pub rows: Vec<Choice>,
    pub index: usize,
    parent: bool,
    /// The model list: S stars a model, D makes it the default and
    /// Shift+Up/Down reorders the starred ones.
    pub models: bool,
}
pub(super) struct Choice {
    pub label: String,
    pub detail: String,
    action: Pick,
}
enum Pick {
    Project(usize, String),
    Environment(usize, String),
    Models,
    Model(Value),
    Option(Value),
    SetOption(String, Value),
    Runtime,
    Interaction,
    Mode(bool, String),
    Workspace,
    Root,
    Checkout(Value),
    Bases,
    Base(String),
    Branches,
    Branch(String),
}
fn choice(label: &str, detail: &str, action: Pick) -> Choice {
    Choice {
        label: label.into(),
        detail: detail.into(),
        action,
    }
}
fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn string(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn models(config: &Value) -> impl Iterator<Item = (&Value, &Value)> {
    array(&config["providers"])
        .iter()
        .filter(|p| p["installed"] == true && p["enabled"] == true)
        .flat_map(|p| array(&p["models"]).iter().map(move |m| (p, m)))
}
fn selection(f: &Favourite) -> Value {
    json!({"instanceId":f.instance,"model":f.model})
}
fn same(f: &Favourite, m: &Value) -> bool {
    m["instanceId"] == f.instance.as_str() && m["model"] == f.model.as_str()
}
fn offers(config: &Value, f: &Favourite) -> bool {
    models(config)
        .any(|(p, m)| p["instanceId"] == f.instance.as_str() && m["slug"] == f.model.as_str())
}
impl App {
    fn menu(&mut self, title: &str, rows: Vec<Choice>, parent: bool) {
        self.menu = Some(Menu {
            title: title.into(),
            rows,
            index: 0,
            parent,
            models: false,
        });
    }
    fn host_shell(&self, i: usize) -> Option<&Shell> {
        if self.active == i {
            Some(&self.shell)
        } else {
            self.others.get(&i).map(|v| &v.1)
        }
    }
    pub(super) fn project_menu(&mut self) {
        let mut rows = vec![choice(
            "No Project",
            "Scratch workspace",
            Pick::Project(self.active, String::new()),
        )];
        let mut repositories = std::collections::BTreeMap::new();
        for (i, h) in self.hosts.iter().enumerate() {
            if let Some(shell) = self.host_shell(i) {
                for p in shell.named_projects() {
                    if let Some(repo) = &p.repository_identity {
                        let key = (&repo.canonical_key, &p.title);
                        if let Some(&index) = repositories.get(&key) {
                            let row: &mut Choice = &mut rows[index];
                            if let Pick::Project(host, _) = &row.action
                                && *host != i
                            {
                                row.detail.push_str(" / ");
                                row.detail.push_str(&h.name);
                                continue;
                            }
                        }
                        repositories.insert(key, rows.len());
                    }
                    rows.push(choice(&p.title, &h.name, Pick::Project(i, p.id.clone())));
                }
            }
        }
        rows[1..].sort_by(|a, b| a.label.cmp(&b.label).then(a.detail.cmp(&b.detail)));
        self.menu("Project", rows, false);
    }
    pub(super) fn environment_menu(&mut self) {
        let mut rows = Vec::new();
        let current = self.shell.project(&self.project);
        for (i, h) in self.hosts.iter().enumerate() {
            if self.project.is_empty() {
                rows.push(choice(
                    &h.name,
                    "Scratch workspace",
                    Pick::Environment(i, String::new()),
                ));
            } else if let Some(shell) = self.host_shell(i) {
                for p in shell.named_projects() {
                    let same_repo = i != self.active
                        && p.repository_identity.is_some()
                        && current.is_some_and(|c| c.repository_identity == p.repository_identity);
                    if p.id == self.project || same_repo {
                        rows.push(choice(
                            &h.name,
                            &p.workspace_root,
                            Pick::Environment(i, p.id.clone()),
                        ));
                    }
                }
            }
        }
        self.menu("Environment", rows, false);
    }
    fn choose_project(&mut self, i: usize, id: String) {
        if self.active != i || self.project != id {
            self.settings = Settings::default();
        }
        self.use_environment(i);
        self.project = id;
    }
    fn choose_environment(&mut self, i: usize, id: String) {
        self.project = id;
        if self.active != i {
            self.settings = Settings::default();
        }
        self.use_environment(i);
    }
    fn use_environment(&mut self, i: usize) {
        if self.active != i {
            self.activate(i);
            self.fetch_models();
        }
    }
    /// Ask the environment for its models without holding up typing, so the
    /// new-thread screen can name the model a thread will start with.
    pub(super) fn fetch_models(&mut self) {
        if let Some(link) = &self.link
            && self.status.is_empty()
        {
            let call = link.session.call("server.getConfig", json!({}));
            self.config_call = Some((self.active, call));
        }
    }
    /// The starred models this environment offers, in the user's order. Before
    /// the environment has sent its list, every starred model.
    fn favourites(&self) -> Vec<Favourite> {
        let config = self.configs.get(&self.active);
        self.prefs
            .models
            .iter()
            .filter(|f| config.is_none_or(|c| offers(c, f)))
            .cloned()
            .collect()
    }
    /// The starred model new threads use on an environment: the one D chose,
    /// or the first in the user's order when that one is not set or not on
    /// offer. Starring never moves it off a model D chose.
    fn preferred(&self, config: &Value) -> Option<&Favourite> {
        let offered = |f: &&Favourite| offers(config, f);
        let chosen = self.prefs.default_model.as_ref().filter(offered);
        chosen.or_else(|| self.prefs.models.iter().find(offered))
    }
    /// What a new thread starts with unless a model is picked: a starred
    /// model if the environment offers one, then the server's default.
    pub(super) fn default_model(&self, config: &Value) -> Option<Value> {
        self.preferred(config)
            .map(selection)
            .or_else(|| commands::model(config).map(|(p, m)| json!({"instanceId":p,"model":m})))
    }
    pub(super) fn offered(config: &Value, m: &Value) -> bool {
        models(config).any(|(p, o)| p["instanceId"] == m["instanceId"] && o["slug"] == m["model"])
    }
    /// The new-thread screen's Model row.
    pub(super) fn model_label(&self) -> String {
        let config = self.configs.get(&self.active);
        let chosen = if self.settings.model.is_null() {
            match config {
                Some(c) => self.default_model(c),
                None => {
                    let chosen = self.prefs.default_model.as_ref();
                    chosen.or(self.prefs.models.first()).map(selection)
                }
            }
        } else {
            Some(self.settings.model.clone())
        };
        let Some(m) = chosen else {
            return "Server default".into();
        };
        config
            .and_then(|c| {
                models(c)
                    .find(|(p, o)| p["instanceId"] == m["instanceId"] && o["slug"] == m["model"])
                    .map(|(_, o)| string(&o["name"]).to_owned())
            })
            .or_else(|| {
                let starred = self.prefs.models.iter().find(|f| same(f, &m));
                starred.map(|f| f.name.clone())
            })
            .unwrap_or_else(|| string(&m["model"]).to_owned())
    }
    /// Left and Right on the new-thread screen's rows step through the
    /// choices in place. Enter opens the same choices as a list.
    pub(super) fn cycle(&mut self, forward: bool) {
        let step = |at: Option<usize>, len: usize| match at {
            Some(i) if forward => (i + 1) % len,
            Some(i) => (i + len - 1) % len,
            None => 0,
        };
        match self.focus {
            1 | 2 => {
                if self.focus == 1 {
                    self.project_menu()
                } else {
                    self.environment_menu()
                }
                let Some(mut menu) = self.menu.take() else {
                    return;
                };
                let repo = self
                    .shell
                    .project(&self.project)
                    .and_then(|p| p.repository_identity.clone().map(|r| (r, p.title.clone())));
                let at = menu.rows.iter().position(|r| match &r.action {
                    Pick::Environment(i, _) => *i == self.active,
                    Pick::Project(_, id) if id.is_empty() => self.project.is_empty(),
                    Pick::Project(i, id) => {
                        (*i == self.active && *id == self.project)
                            || self
                                .host_shell(*i)
                                .and_then(|s| s.project(id))
                                .zip(repo.as_ref())
                                .is_some_and(|(p, (r, title))| {
                                    p.repository_identity.as_ref() == Some(r) && &p.title == title
                                })
                    }
                    _ => false,
                });
                if menu.rows.len() < 2 && at.is_some() {
                    return;
                }
                if menu.rows.is_empty() {
                    return;
                }
                let next = step(at, menu.rows.len());
                match menu.rows.swap_remove(next).action {
                    Pick::Project(i, id) => self.choose_project(i, id),
                    Pick::Environment(i, id) => self.choose_environment(i, id),
                    _ => {}
                }
            }
            3 => {
                let starred = self.favourites();
                if starred.is_empty() {
                    return self.model_menu();
                }
                let current = if self.settings.model.is_null() {
                    self.configs
                        .get(&self.active)
                        .and_then(|c| self.default_model(c))
                } else {
                    Some(self.settings.model.clone())
                };
                let at = current.and_then(|m| starred.iter().position(|f| same(f, &m)));
                self.settings.model = selection(&starred[step(at, starred.len())]);
            }
            _ => self.open_settings(),
        }
    }
    /// The model list on its own, from the new-thread screen.
    pub(super) fn model_menu(&mut self) {
        self.settings.direct = true;
        if let Some(config) = self.configs.get(&self.active) {
            self.settings.config = config.clone();
            self.pick(Pick::Models);
        } else {
            self.call(("server.getConfig", json!({})), Action::Config);
        }
    }
    fn model_rows(&self) -> Vec<Choice> {
        let config = &self.settings.config;
        let provider = |p: &Value| {
            p["displayName"]
                .as_str()
                .unwrap_or(string(&p["instanceId"]))
                .to_owned()
        };
        let pick = |p: &Value, m: &Value| {
            Pick::Model(json!({"instanceId":p["instanceId"],"model":m["slug"]}))
        };
        let is = |f: &Favourite, p: &Value, m: &Value| {
            p["instanceId"] == f.instance.as_str() && m["slug"] == f.model.as_str()
        };
        let default = self.preferred(config);
        let mut rows = Vec::new();
        for f in &self.prefs.models {
            if let Some((p, m)) = models(config).find(|(p, m)| is(f, p, m)) {
                let rank = if default == Some(f) {
                    "Default"
                } else {
                    "Starred"
                };
                let detail = format!("{rank}  /  {}", provider(p));
                rows.push(choice(string(&m["name"]), &detail, pick(p, m)));
            }
        }
        for (p, m) in models(config) {
            if !self.prefs.models.iter().any(|f| is(f, p, m)) {
                rows.push(choice(string(&m["name"]), &provider(p), pick(p, m)));
            }
        }
        rows
    }
    /// Show the model list with `current` selected.
    fn show_models(&mut self, current: &Value) {
        let rows = self.model_rows();
        let index = rows
            .iter()
            .position(|r| matches!(&r.action, Pick::Model(m) if m["instanceId"] == current["instanceId"] && m["model"] == current["model"]))
            .unwrap_or(0);
        self.menu = Some(Menu {
            title: "Model".into(),
            rows,
            index,
            parent: !self.settings.direct,
            models: true,
        });
    }
    /// S, D and Shift+Up/Down in the model list.
    fn arrange(&mut self, k: Key, shift: bool) -> bool {
        let Some(menu) = self.menu.as_ref().filter(|m| m.models) else {
            return false;
        };
        let Some(Pick::Model(m)) = menu.rows.get(menu.index).map(|r| &r.action) else {
            return false;
        };
        let m = m.clone();
        let name = menu.rows[menu.index].label.clone();
        let favourites = &mut self.prefs.models;
        let default = &mut self.prefs.default_model;
        let is_default = default.as_ref().is_some_and(|f| same(f, &m));
        let at = favourites.iter().position(|f| same(f, &m));
        let star = Favourite {
            instance: string(&m["instanceId"]).into(),
            model: string(&m["model"]).into(),
            name,
        };
        // Neighbours are the starred models this environment offers, so a
        // move never hides behind one that is not on the list.
        let shown: Vec<usize> = (0..favourites.len())
            .filter(|&i| offers(&self.settings.config, &favourites[i]))
            .collect();
        let place = at.and_then(|i| shown.iter().position(|&s| s == i));
        match (k, at) {
            (Key::Text('s' | 'S'), Some(i)) => {
                favourites.remove(i);
                if is_default {
                    *default = None;
                }
            }
            // A star is only a star: the default stays where D put it.
            (Key::Text('s' | 'S'), None) => favourites.push(star),
            (Key::Text('d' | 'D'), _) if is_default => *default = None,
            (Key::Text('d' | 'D'), at) => {
                // The saved copy is the starred one, so the two compare equal.
                let star = match at {
                    Some(i) => favourites[i].clone(),
                    None => {
                        favourites.push(star.clone());
                        star
                    }
                };
                *default = Some(star);
            }
            (Key::Up, Some(i)) if shift => match place {
                Some(n) if n > 0 => favourites.swap(i, shown[n - 1]),
                _ => return true,
            },
            (Key::Down, Some(i)) if shift => match place {
                Some(n) if n + 1 < shown.len() => favourites.swap(i, shown[n + 1]),
                _ => return true,
            },
            (Key::Up | Key::Down, None) if shift => return true,
            _ => return false,
        }
        self.save_preferences();
        self.show_models(&m);
        true
    }
    fn live(&self) -> bool {
        self.screen == Screen::Actions
    }
    pub(super) fn open_settings(&mut self) {
        self.settings.direct = false;
        let project = if self.live() {
            let Some(t) = self.shell.threads.iter().find(|t| t.id == self.thread.id) else {
                self.notice = "Waiting for thread settings".into();
                return;
            };
            self.settings = Settings::default();
            self.settings.model = json!({
                "instanceId": t.model_selection.instance_id,
                "model": t.model_selection.model,
                "options": t.model_selection.options,
            });
            self.settings.runtime = t.runtime_mode.clone();
            self.settings.interaction = t.interaction_mode.clone();
            self.settings.workspace = json!({
                "type": if t.worktree_path.is_some() { "existing_worktree" } else { "root" },
                "worktreePath": t.worktree_path,
                "branch": t.branch,
            });
            &t.project_id
        } else {
            &self.project
        };
        self.settings.root = self
            .shell
            .project(project)
            .map(|p| p.workspace_root.clone())
            .unwrap_or_default();
        self.call(("server.getConfig", json!({})), Action::Config);
    }
    pub(super) fn config_loaded(&mut self, config: Value) {
        self.configs.insert(self.active, config.clone());
        self.settings.config = config;
        if self.settings.direct {
            return self.pick(Pick::Models);
        }
        if self.settings.model.is_null()
            && let Some(model) = self.default_model(&self.settings.config)
        {
            self.settings.model = model;
        }
        self.settings_menu();
    }
    pub(super) fn settings_menu(&mut self) {
        let s = &self.settings;
        let mut rows = vec![choice("Model", string(&s.model["model"]), Pick::Models)];
        if let Some((_, m)) = models(&s.config).find(|(p, m)| {
            p["instanceId"] == s.model["instanceId"] && m["slug"] == s.model["model"]
        }) {
            for d in array(&m["capabilities"]["optionDescriptors"]) {
                let v = array(&s.model["options"])
                    .iter()
                    .find(|v| v["id"] == d["id"])
                    .map(|v| &v["value"])
                    .unwrap_or(&d["currentValue"]);
                let label = match v {
                    Value::String(s) => s.as_str(),
                    Value::Bool(true) => "On",
                    Value::Bool(false) => "Off",
                    _ => "Provider default",
                };
                rows.push(choice(string(&d["label"]), label, Pick::Option(d.clone())));
            }
        }
        if !s.root.is_empty() {
            let description = s.workspace["worktreePath"]
                .as_str()
                .or(s.workspace["baseRef"].as_str())
                .unwrap_or("Project root");
            let detail = match s.workspace["branch"].as_str() {
                Some(branch) => format!("{branch} / {description}"),
                None if s.workspace["type"] == "worktree" => {
                    format!("New worktree from {description}")
                }
                None => description.to_owned(),
            };
            rows.push(choice("Workspace and branch", &detail, Pick::Workspace));
        }
        rows.push(choice("Permissions", &s.runtime, Pick::Runtime));
        rows.push(choice(
            "Interaction mode",
            &s.interaction,
            Pick::Interaction,
        ));
        self.menu("Thread settings", rows, false);
    }
    fn fetch_refs(&mut self, cursor: u64) {
        self.call(
            (
                "vcs.listRefs",
                json!({"cwd":self.settings.root,"cursor":cursor,"limit":200}),
            ),
            Action::Refs,
        );
    }
    pub(super) fn refs_loaded(&mut self, page: Value) {
        self.settings.refs.extend_from_slice(array(&page["refs"]));
        if let Some(cursor) = page["nextCursor"].as_u64() {
            self.fetch_refs(cursor);
            return;
        }
        let mut rows = vec![choice("Project root", &self.settings.root, Pick::Root)];
        if !self.settings.refs.is_empty() {
            rows.push(choice("New worktree", "Choose a base branch", Pick::Bases));
            rows.push(choice(
                "Change branch",
                "Choose a local branch",
                Pick::Branches,
            ));
        }
        for r in &self.settings.refs {
            if let Some(path) = r["worktreePath"].as_str()
                && path != self.settings.root
            {
                rows.push(choice(string(&r["name"]), path, Pick::Checkout(r.clone())));
            }
        }
        self.menu("Workspace and branch", rows, true);
    }
    fn dispatch_setting(&mut self, kind: &str, body: Value) {
        let mut p = body;
        p["type"] = kind.into();
        p["threadId"] = self.thread.id.clone().into();
        p["commandId"] = commands::uuid().into();
        self.call((commands::DISPATCH, p), Action::SettingSaved);
    }
    pub(super) fn save_workspace(&mut self, path: Value, branch: &str) {
        let mut workspace = if path.is_null() {
            json!({"type":"root"})
        } else {
            json!({"type":"existing_worktree","worktreePath":path})
        };
        if !branch.is_empty() {
            workspace["branch"] = branch.into();
        }
        if self.live() {
            self.dispatch_setting(
                "thread.metadata.update",
                json!({"worktreePath":path,"branch":(!branch.is_empty()).then_some(branch),"expectedWorktreePath":self.settings.workspace["worktreePath"],"expectedBranch":self.settings.workspace["branch"]}),
            );
            self.settings.workspace = workspace;
        } else {
            self.settings.switch_on_launch = None;
            self.settings.workspace = workspace;
            self.settings_menu();
        }
    }
    fn set_model(&mut self, m: Value) {
        if self.live() {
            let kind = if m["instanceId"] == self.settings.model["instanceId"] {
                "thread.model-selection.set"
            } else {
                "provider.switch"
            };
            self.dispatch_setting(kind, json!({"modelSelection":m.clone()}));
            self.settings.model = m;
        } else {
            self.settings.model = m;
            if self.settings.direct {
                self.focus = 0;
            } else {
                self.settings_menu();
            }
        }
    }
    pub(super) fn menu_key(&mut self, k: Key, shift: bool) {
        if self.arrange(k, shift) {
            return;
        }
        let menu = self.menu.as_mut().unwrap();
        // The first nine rows show their number: typing it picks the row.
        let row = match k {
            Key::Text(c @ '1'..='9') => Some(c as usize - '1' as usize),
            Key::Right | Key::Enter => Some(menu.index),
            _ => None,
        };
        match k {
            Key::Up => menu.index = menu.index.saturating_sub(1),
            Key::Down => menu.index = (menu.index + 1).min(menu.rows.len().saturating_sub(1)),
            Key::Escape | Key::Left => {
                if menu.parent {
                    self.settings_menu()
                } else {
                    self.menu = None;
                }
            }
            _ => {
                if let Some(row) = row.filter(|&row| row < menu.rows.len()) {
                    let item = self.menu.take().unwrap().rows.remove(row);
                    self.pick(item.action);
                }
            }
        }
    }
    fn pick(&mut self, pick: Pick) {
        match pick {
            Pick::Project(i, id) => {
                self.choose_project(i, id);
                self.focus = 2;
                self.environment_menu();
                // One environment has it: nothing to choose.
                if self.menu.as_ref().is_some_and(|m| m.rows.len() == 1) {
                    let only = self.menu.take().unwrap().rows.remove(0);
                    self.pick(only.action);
                }
            }
            Pick::Environment(i, id) => {
                self.choose_environment(i, id);
                self.focus = 0;
            }
            Pick::Models => {
                let current = if self.settings.model.is_null() {
                    self.default_model(&self.settings.config)
                } else {
                    Some(self.settings.model.clone())
                };
                self.show_models(&current.unwrap_or_default());
            }
            Pick::Model(m)
                if !self.settings.direct
                    && m["instanceId"] == self.settings.model["instanceId"]
                    && m["model"] == self.settings.model["model"] =>
            {
                self.settings_menu()
            }
            Pick::Model(m) => self.set_model(m),
            Pick::Option(d) => {
                let id = string(&d["id"]).to_owned();
                let mut rows = vec![choice(
                    "Provider default",
                    "",
                    Pick::SetOption(id.clone(), Value::Null),
                )];
                if d["type"] == "boolean" {
                    for (label, v) in [("On", true), ("Off", false)] {
                        rows.push(choice(label, "", Pick::SetOption(id.clone(), v.into())));
                    }
                } else {
                    rows.extend(array(&d["options"]).iter().map(|o| {
                        choice(
                            string(&o["label"]),
                            string(&o["description"]),
                            Pick::SetOption(id.clone(), o["id"].clone()),
                        )
                    }));
                }
                self.menu(string(&d["label"]), rows, true);
            }
            Pick::SetOption(id, value) => {
                let mut m = self.settings.model.clone();
                let mut opts = array(&m["options"]).to_vec();
                opts.retain(|o| o["id"] != id);
                if !value.is_null() {
                    opts.push(json!({"id":id,"value":value}));
                }
                m["options"] = opts.into();
                self.set_model(m);
            }
            Pick::Runtime | Pick::Interaction => {
                let runtime = matches!(pick, Pick::Runtime);
                let modes: &[&str] = if runtime {
                    &[
                        "approval-required",
                        "auto-accept-edits",
                        "auto",
                        "full-access",
                    ]
                } else {
                    &["default", "plan"]
                };
                self.menu(
                    if runtime {
                        "Permissions"
                    } else {
                        "Interaction mode"
                    },
                    modes
                        .iter()
                        .map(|s| choice(s, "", Pick::Mode(runtime, s.to_string())))
                        .collect(),
                    true,
                );
            }
            Pick::Mode(runtime, mode) => {
                if self.live() {
                    if runtime {
                        self.dispatch_setting(
                            "thread.runtime-mode.set",
                            json!({"runtimeMode":mode}),
                        );
                    } else {
                        self.dispatch_setting(
                            "thread.interaction-mode.set",
                            json!({"interactionMode":mode}),
                        );
                    }
                }
                if runtime {
                    self.settings.runtime = mode;
                } else {
                    self.settings.interaction = mode;
                }
                if !self.live() {
                    self.settings_menu();
                }
            }
            Pick::Workspace => {
                self.settings.refs.clear();
                self.fetch_refs(0);
            }
            Pick::Root => {
                let branch = self
                    .settings
                    .refs
                    .iter()
                    .find(|r| r["current"] == true)
                    .map(|r| string(&r["name"]).to_owned())
                    .unwrap_or_default();
                self.save_workspace(Value::Null, &branch);
            }
            Pick::Checkout(r) => self.save_workspace(r["worktreePath"].clone(), string(&r["name"])),
            Pick::Bases | Pick::Branches => {
                let bases = matches!(pick, Pick::Bases);
                let rows = self
                    .settings
                    .refs
                    .iter()
                    .filter(|r| bases || r["isRemote"] != true)
                    .map(|r| {
                        let name = string(&r["name"]);
                        choice(
                            name,
                            string(&r["worktreePath"]),
                            if bases {
                                Pick::Base(name.into())
                            } else {
                                Pick::Branch(name.into())
                            },
                        )
                    })
                    .collect();
                self.menu(
                    if bases {
                        "Base branch for new worktree"
                    } else {
                        "Branch"
                    },
                    rows,
                    true,
                );
            }
            Pick::Base(base) => {
                if self.live() {
                    let branch = format!("codedeck-{}", &commands::uuid()[..8]);
                    let request = json!({
                        "cwd": self.settings.root,
                        "refName": base,
                        "newRefName": branch,
                        "baseRefName": base,
                        "path": null,
                    });
                    self.call(("vcs.createWorktree", request), Action::WorktreeCreated);
                } else {
                    self.settings.switch_on_launch = None;
                    self.settings.workspace = json!({"type":"worktree","baseRef":base});
                    self.settings_menu();
                }
            }
            Pick::Branch(branch) => {
                if let Some(r) = self
                    .settings
                    .refs
                    .iter()
                    .find(|r| r["name"] == branch && r["worktreePath"].is_string())
                {
                    let path = if r["worktreePath"] == self.settings.root {
                        Value::Null
                    } else {
                        r["worktreePath"].clone()
                    };
                    self.save_workspace(path, &branch);
                } else if self.live() {
                    let cwd = self.settings.workspace["worktreePath"]
                        .as_str()
                        .unwrap_or(&self.settings.root);
                    self.call(
                        ("vcs.switchRef", json!({"cwd":cwd,"refName":branch})),
                        Action::BranchSwitched(branch),
                    );
                } else {
                    let path = self.settings.workspace["worktreePath"].clone();
                    let cwd = path.as_str().unwrap_or(&self.settings.root).to_owned();
                    self.save_workspace(path, &branch);
                    self.settings.switch_on_launch = Some((cwd, branch));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_then_environment_uses_the_environment_local_project_id() {
        let mut app = App {
            draft: "Keep typing".into(),
            ..App::default()
        };
        for (i, id) in ["local-project", "remote-project"].into_iter().enumerate() {
            app.hosts.push(Host {
                name: id.into(),
                url: id.into(),
                token: String::new(),
                expires: 0,
            });
            let mut shell = Shell::default();
            shell.apply(&json!({"kind":"snapshot","snapshot":{"projects":[
                {"id":id,"title":"Deck","repositoryIdentity":{"canonicalKey":"org/deck"}},
                {"id":format!("scratch-{i}"),"title":if i==0 {"No project"}else{"No Project"}},
                {"id":"old","archivedAt":"yesterday"}
            ]}}));
            if i == 0 {
                app.shell = shell;
            } else {
                app.others.insert(i, (None, shell, String::new()));
            }
        }
        app.project_menu();
        assert_eq!(app.menu.as_ref().unwrap().rows.len(), 2);
        assert_eq!(app.menu.as_ref().unwrap().rows[0].label, "No Project");
        app.menu_key(Key::Down, false);
        app.menu_key(Key::Enter, false);
        assert_eq!(app.menu.as_ref().unwrap().rows.len(), 2);
        app.menu_key(Key::Down, false);
        app.menu_key(Key::Enter, false);
        assert_eq!(app.active, 1);
        assert_eq!(app.project, "remote-project");
        app.project_menu();
        app.menu_key(Key::Enter, false);
        assert_eq!(app.menu.as_ref().unwrap().title, "Environment");
        assert_eq!(app.menu.as_ref().unwrap().rows.len(), 2);
        app.menu_key(Key::Enter, false);
        assert_eq!(app.active, 0);
        assert!(app.project.is_empty());
        assert_eq!(app.draft, "Keep typing");
    }

    fn two_providers() -> Value {
        json!({"providers":[
            {"instanceId":"a","displayName":"Alpha","enabled":true,"installed":true,"models":[
                {"slug":"small","name":"Small","isDefault":true},{"slug":"large","name":"Large"}]},
            {"instanceId":"b","enabled":true,"installed":true,"models":[{"slug":"coder","name":"Coder"}]},
            {"instanceId":"off","enabled":false,"installed":true,"models":[{"slug":"x","name":"X"}]}
        ]})
    }
    fn labels(app: &App) -> Vec<(String, String)> {
        let rows = &app.menu.as_ref().unwrap().rows;
        rows.iter()
            .map(|r| (r.label.clone(), r.detail.clone()))
            .collect()
    }

    #[test]
    fn starred_models_lead_the_list_and_d_pins_the_default() {
        let root = std::env::temp_dir().join(commands::uuid());
        std::fs::create_dir(&root).unwrap();
        let mut app = App {
            root: root.clone(),
            screen: Screen::FirstMessage,
            ..App::default()
        };
        app.configs.insert(0, two_providers());
        assert_eq!(app.model_label(), "Small");
        app.model_menu();
        assert_eq!(
            labels(&app),
            [("Small", "Alpha"), ("Large", "Alpha"), ("Coder", "b")]
                .map(|(a, b)| (a.to_string(), b.to_string()))
        );
        // Star Coder, then Large: they lead in that order. With no default
        // chosen, new threads use the first.
        app.menu_key(Key::Text('3'), false);
        assert_eq!(
            (app.settings.model["model"].as_str(), app.focus),
            (Some("coder"), 0)
        );
        app.settings = Settings::default();
        app.model_menu();
        for _ in 0..2 {
            app.menu_key(Key::Down, false);
        }
        app.menu_key(Key::Text('s'), false);
        assert_eq!(app.menu.as_ref().unwrap().index, 0);
        app.menu_key(Key::Down, false);
        app.menu_key(Key::Down, false);
        app.menu_key(Key::Text('S'), false);
        assert_eq!(
            labels(&app)
                .iter()
                .map(|r| r.1.as_str())
                .collect::<Vec<_>>(),
            ["Default  /  b", "Starred  /  Alpha", "Alpha"]
        );
        assert_eq!(app.menu.as_ref().unwrap().index, 1);
        assert_eq!(app.model_label(), "Coder");
        // Shift+Up moves Large first. D on Coder makes it the default where it is.
        app.menu_key(Key::Up, true);
        assert_eq!(
            labels(&app)[0],
            ("Large".into(), "Default  /  Alpha".into())
        );
        assert_eq!(app.menu.as_ref().unwrap().index, 0);
        app.menu_key(Key::Up, true);
        app.menu_key(Key::Down, false);
        app.menu_key(Key::Text('d'), false);
        assert_eq!(
            app.prefs
                .models
                .iter()
                .map(|f| f.name.as_str())
                .collect::<Vec<_>>(),
            ["Large", "Coder"]
        );
        assert_eq!(
            labels(&app)
                .iter()
                .map(|r| r.1.as_str())
                .collect::<Vec<_>>(),
            ["Starred  /  Alpha", "Default  /  b", "Alpha"]
        );
        // The order is saved, and S on a starred model removes its star.
        let saved: Preferences =
            serde_json::from_slice(&std::fs::read(root.join("preferences.json")).unwrap()).unwrap();
        assert!(saved.models == app.prefs.models);
        assert!(saved.default_model == app.prefs.default_model);
        app.menu_key(Key::Escape, false);
        assert!(app.menu.is_none());
        assert_eq!(app.model_label(), "Coder");
        assert_eq!(
            app.default_model(&two_providers()).unwrap()["model"],
            "coder"
        );
        // Left and Right on the Model row step through the starred models.
        app.focus = 3;
        app.cycle(true);
        assert_eq!(app.model_label(), "Large");
        app.cycle(true);
        assert_eq!(app.model_label(), "Coder");
        app.cycle(false);
        assert_eq!(app.model_label(), "Large");
        // An environment without the starred models falls back to its own default.
        let other = json!({"providers":[{"instanceId":"c","enabled":true,"installed":true,
            "models":[{"slug":"only","name":"Only"}]}]});
        assert_eq!(app.default_model(&other).unwrap()["model"], "only");
        assert!(!App::offered(&other, &app.settings.model));
        // Taking the star off the default leaves the first starred model.
        app.focus = 0;
        app.model_menu();
        app.menu_key(Key::Down, false);
        app.menu_key(Key::Text('s'), false);
        assert!(app.prefs.default_model.is_none());
        assert_eq!(
            app.default_model(&two_providers()).unwrap()["model"],
            "large"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rows_cycle_in_place_and_a_lone_environment_is_not_asked_for() {
        let mut app = App {
            screen: Screen::FirstMessage,
            draft: "Keep typing".into(),
            ..App::default()
        };
        for name in ["laptop", "lab"] {
            app.hosts.push(Host {
                name: name.into(),
                url: name.into(),
                token: String::new(),
                expires: 0,
            });
        }
        app.shell
            .apply(&json!({"kind":"snapshot","snapshot":{"projects":[
            {"id":"deck","title":"Deck","repositoryIdentity":{"canonicalKey":"org/deck"}},
            {"id":"notes","title":"Notes"}]}}));
        let mut lab = Shell::default();
        lab.apply(&json!({"kind":"snapshot","snapshot":{"projects":[
            {"id":"deck-lab","title":"Deck","repositoryIdentity":{"canonicalKey":"org/deck"}}]}}));
        app.others.insert(1, (None, lab, String::new()));
        // Notes lives on one environment: picking it returns to the message.
        app.project_menu();
        app.menu_key(Key::Text('3'), false);
        assert!(app.menu.is_none());
        assert_eq!(
            (app.project.as_str(), app.active, app.focus),
            ("notes", 0, 0)
        );
        // Right on the Project row wraps to No Project, then Deck.
        app.focus = 1;
        app.cycle(true);
        assert!(app.project.is_empty());
        app.cycle(true);
        assert_eq!(app.project, "deck");
        // Right on the Environment row moves Deck to the lab's checkout and back.
        app.focus = 2;
        app.cycle(true);
        assert_eq!((app.project.as_str(), app.active), ("deck-lab", 1));
        // The Project row still knows which project that is.
        app.focus = 1;
        app.cycle(false);
        assert!(app.project.is_empty());
        assert_eq!(app.draft, "Keep typing");
    }

    #[test]
    fn changing_one_model_option_preserves_other_overrides() {
        let mut app = App::default();
        app.config_loaded(json!({"providers":[{
            "instanceId":"test","enabled":true,"installed":true,
            "models":[{"slug":"m","capabilities":{"optionDescriptors":[
                {"id":"reasoning","type":"select","label":"Effort","options":[{"id":"high","label":"High"}]},
                {"id":"fastMode","type":"boolean","label":"Fast mode"}
            ]}}]
        }]}));
        app.pick(Pick::SetOption("reasoning".into(), "high".into()));
        app.menu_key(Key::Down, false);
        app.menu_key(Key::Down, false);
        app.menu_key(Key::Enter, false);
        app.menu_key(Key::Down, false);
        app.menu_key(Key::Enter, false);
        assert_eq!(
            app.settings.model["options"],
            json!([
                {"id":"reasoning","value":"high"},{"id":"fastMode","value":true}
            ])
        );
        app.pick(Pick::SetOption("reasoning".into(), Value::Null));
        assert_eq!(
            app.settings.model["options"],
            json!([{"id":"fastMode","value":true}])
        );
    }
}
