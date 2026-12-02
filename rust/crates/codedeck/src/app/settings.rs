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
        }
    }
}

pub(super) struct Menu {
    pub title: String,
    pub rows: Vec<Choice>,
    pub index: usize,
    parent: bool,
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
impl App {
    fn menu(&mut self, title: &str, rows: Vec<Choice>, parent: bool) {
        self.menu = Some(Menu {
            title: title.into(),
            rows,
            index: 0,
            parent,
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
    fn live(&self) -> bool {
        self.screen == Screen::Actions
    }
    pub(super) fn open_settings(&mut self) {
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
        if self.settings.model.is_null()
            && let Some((provider, model)) = commands::model(&config)
        {
            self.settings.model = json!({"instanceId":provider,"model":model});
        }
        self.settings.config = config;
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
            self.settings_menu();
        }
    }
    pub(super) fn menu_key(&mut self, k: Key) {
        let menu = self.menu.as_mut().unwrap();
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
            Key::Right | Key::Enter if !menu.rows.is_empty() => {
                let idx = menu.index;
                let item = self.menu.take().unwrap().rows.remove(idx);
                self.pick(item.action);
            }
            _ => (),
        }
    }
    fn pick(&mut self, pick: Pick) {
        match pick {
            Pick::Project(i, id) => {
                if self.active != i || self.project != id {
                    self.settings = Settings::default();
                }
                self.activate(i);
                self.project = id;
                self.focus = 2;
                self.environment_menu();
            }
            Pick::Environment(i, id) => {
                self.project = id;
                if self.active != i {
                    self.settings = Settings::default();
                }
                self.activate(i);
                self.focus = 0;
            }
            Pick::Models => {
                let rows = models(&self.settings.config)
                    .map(|(p, m)| {
                        choice(
                            string(&m["name"]),
                            string(&p["instanceId"]),
                            Pick::Model(json!({"instanceId":p["instanceId"],"model":m["slug"]})),
                        )
                    })
                    .collect();
                self.menu("Model", rows, true);
            }
            Pick::Model(m)
                if m["instanceId"] == self.settings.model["instanceId"]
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
        app.menu_key(Key::Down);
        app.menu_key(Key::Enter);
        assert_eq!(app.menu.as_ref().unwrap().rows.len(), 2);
        app.menu_key(Key::Down);
        app.menu_key(Key::Enter);
        assert_eq!(app.active, 1);
        assert_eq!(app.project, "remote-project");
        app.project_menu();
        app.menu_key(Key::Enter);
        assert_eq!(app.menu.as_ref().unwrap().title, "Environment");
        assert_eq!(app.menu.as_ref().unwrap().rows.len(), 2);
        app.menu_key(Key::Enter);
        assert_eq!(app.active, 0);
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
        app.menu_key(Key::Down);
        app.menu_key(Key::Down);
        app.menu_key(Key::Enter);
        app.menu_key(Key::Down);
        app.menu_key(Key::Enter);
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
