use super::*;
use linux_display::Frame;
use serde_json::json;
use std::{fs, path::Path};
pub fn screenshots(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let mut frame = Frame::default();
    let mut save = |app: &mut App, name: &str| {
        app.draw(&mut frame);
        frame.png(&dir.join(format!("{name}.png")))
    };
    let mut app = App::default();
    save(&mut app, "unpaired")?;
    app.hosts.push(Host {
        name: "laptop".into(),
        url: "laptop".into(),
        token: String::new(),
        expires: 0,
    });
    save(&mut app, "servers")?;
    app.enter(Screen::Pair);
    app.url = "laptop".into();
    app.code_field = true;
    app.code = "build-box".into();
    save(&mut app, "pair")?;
    let (_tx, rx) = mpsc::channel();
    app.add_rx = Some(rx);
    save(&mut app, "pairing")?;
    app.add_rx = None;
    app.enter(Screen::Environment);
    save(&mut app, "environments")?;
    app.enter(Screen::Key);
    app.public_key = "Device public key appears here".into();
    save(&mut app, "device-key")?;
    app.enter(Screen::ProjectForm);
    app.url = "Sample project".into();
    app.code = "/work/sample".into();
    save(&mut app, "project-form")?;
    app.enter(Screen::Archived);
    app.archived.push(codedeck::model::ThreadSummary {
        title: "Check display".into(),
        ..Default::default()
    });
    save(&mut app, "archive")?;
    app.enter(Screen::Inbox);
    for (name, status) in [
        ("connecting", "Connecting..."),
        ("offline", "Offline: connection refused"),
        ("expired", "Pair again"),
    ] {
        app.status = status.into();
        save(&mut app, name)?
    }
    app.status.clear();
    app.shell.ready = true;
    save(&mut app, "empty-inbox")?;
    app.shell.apply(&json!({"kind":"snapshot","snapshot":{"projects":[{"id":"board","title":"Panel","workspaceRoot":"/src/panel"},{"id":"fw","title":"Firmware","workspaceRoot":"/src/firmware"}],"threads":[
        {"id":"lcd","title":"Check panel timing","projectId":"board","pendingRuntimeRequest":{"id":"q"}},
        {"id":"keyboard","title":"Trace a missed key press","projectId":"fw","status":"running"},
        {"id":"sound","title":"Restore speaker volume","projectId":"board"},
        {"id":"wifi","title":"Remember the workshop network","projectId":"board"}]}}));
    save(&mut app, "inbox")?;
    for name in ["build-box", "lab"] {
        app.hosts.push(Host {
            name: name.into(),
            url: String::new(),
            token: String::new(),
            expires: 0,
        });
    }
    let mut build = Shell::default();
    build.apply(
        &json!({"kind":"snapshot","snapshot":{"projects":[],"threads":[{
            "id":"build","title":"Verify power draw","updatedAt":"2026-01-01T12:00:00Z"
        }]}}),
    );
    app.others.insert(1, (None, build, String::new()));
    app.others
        .insert(2, (None, Shell::default(), "Offline".into()));
    app.prefs.filter = 2;
    save(&mut app, "combined-inbox")?;
    app.shell.threads.push(codedeck::model::ThreadSummary {
        id: "later".into(),
        title: "Check battery life".into(),
        snoozed_until: Some("2999-01-01T00:00:00.000Z".into()),
        ..Default::default()
    });
    app.shell.threads.push(codedeck::model::ThreadSummary {
        id: "done".into(),
        title: "Test the display".into(),
        settled_override: Some("settled".into()),
        ..Default::default()
    });
    for (index, name) in [(1, "working"), (3, "snoozed"), (4, "settled")] {
        app.prefs.filter = index;
        save(&mut app, name)?;
    }
    {
        let mut sample = Frame::default();
        app.prefs.filter = 0;
        app.draw(&mut sample);
        let mut canvas = ui::Canvas(&mut sample, ui::Palette::MINT);
        for selected in (0..FILTERS.len()).rev() {
            canvas.box_at(0, 0, 320, 20, 0, ui::Palette::MINT.paper);
            assert!(draw::filter_chips(&mut canvas, selected, [9999; 5]) <= 320);
        }
        sample.png(&dir.join("chips-large-counts.png"))?;
    }
    app.enter(Screen::Projects);
    save(&mut app, "projects")?;
    app.project = "board".into();
    app.enter(Screen::FirstMessage);
    app.draft = "Check the panel timing".into();
    save(&mut app, "new-thread")?;
    app.project_menu();
    save(&mut app, "new-project")?;
    app.environment_menu();
    save(&mut app, "new-environment")?;
    app.menu = None;
    let providers = json!({"providers":[
        {"instanceId":"alpha","displayName":"Alpha","enabled":true,"installed":true,"models":[
            {"slug":"small","name":"Alpha Small","isDefault":true},
            {"slug":"large","name":"Alpha Large"}]},
        {"instanceId":"beta","displayName":"Beta","enabled":true,"installed":true,"models":[
            {"slug":"coder","name":"Beta Coder"}]}]});
    app.configs.insert(app.active, providers);
    for (instance, model, name) in [
        ("beta", "coder", "Beta Coder"),
        ("alpha", "large", "Alpha Large"),
    ] {
        app.prefs.models.push(Favourite {
            instance: instance.into(),
            model: model.into(),
            name: name.into(),
        });
    }
    app.prefs.default_model = app.prefs.models.first().cloned();
    app.focus = 3;
    save(&mut app, "new-model")?;
    app.model_menu();
    app.menu_key(Key::Down, false);
    save(&mut app, "models")?;
    app.menu_key(Key::Enter, false);
    assert_eq!(app.settings.model["model"], "large");
    app.settings = Settings::default();
    app.focus = 1;
    app.project.clear();
    save(&mut app, "new-no-project")?;
    app.focus = 0;
    app.recording_label = "Recording".into();
    app.transcript = "Check panel timing".into();
    save(&mut app, "voice-live")?;
    app.recording_label = "Transcribing".into();
    save(&mut app, "voice-finishing")?;
    app.recording_label.clear();
    app.transcript.clear();
    app.notice = "Cannot capture from default microphone".into();
    save(&mut app, "voice-error")?;
    app.enter(Screen::Actions);
    save(&mut app, "thread-actions")?;
    app.thread.id = "done".into();
    save(&mut app, "unsettle-action")?;
    app.selected = 5;
    save(&mut app, "unsnooze-action")?;
    app.enter(Screen::Thread);
    app.thread = Thread::new("lcd");
    app.draft.clear();
    save(&mut app, "loading-thread")?;
    app.thread.apply(&json!({"kind":"snapshot","projection":{"turnItems":[
        {"type":"user_message","ordinal":1,"text":"Why does the panel flash when the desk opens?"},
        {"type":"assistant_message","ordinal":2,"text":"The first flush skips rows that match the old frame. I'll check the display test."},
        {"type":"command_execution","ordinal":3,"input":"cargo test -p linux-display","exitCode":0},
        {"type":"file_change","ordinal":4,"fileName":"src/display.rs","additions":7,"deletions":2},
        {"type":"assistant_message","ordinal":5,"text":"The first frame now writes every row.","streaming":true}
    ]}}));
    app.draft = "Show the diff".into();
    save(&mut app, "thread")?;
    app.recording_label = "Recording".into();
    app.transcript = "Check the changed line".into();
    save(&mut app, "composer-dictation")?;
    app.recording_label.clear();
    app.transcript.clear();
    app.thread.items[0].text=Some("Why does the panel flash when the desk opens? After I leave the terminal and open the launcher, the last line of text stays on screen until I move the selection down. It only happens the first time.".into());
    app.top = Some(0);
    save(&mut app, "scrollback")?;
    app.thread.apply(&json!({"kind":"event","event":{"type":"runtime-request.updated","payload":{"id":"q","status":"pending","kind":"command"}}}));
    app.thread.apply(&json!({"kind":"event","event":{"type":"turn-item.updated","payload":{"id":"req","type":"approval_request","requestId":"q","prompt":"cargo test --workspace"}}}));
    save(&mut app, "approval")?;
    // The provider names only the action. The command is on the row it ran from.
    app.thread.apply(&json!({"kind":"event","event":{"type":"turn-item.updated","payload":{"id":"run","type":"command_execution","ordinal":6,"title":"Ran command","nativeItemRef":{"nativeId":"call"},
        "input":"set -eu\nfor crate in linux-display ui input terminal; do\n  cargo test -p \"$crate\" --release -- --test-threads 1\ndone\ncargo clippy --workspace --all-targets -- -D warnings\ncargo fmt --check"}}}));
    app.thread.apply(&json!({"kind":"event","event":{"type":"turn-item.updated","payload":{"id":"req","type":"approval_request","ordinal":7,"requestId":"q","prompt":"Ran command","reason":"Runs outside the sandbox","nativeItemRef":{"nativeId":"call"}}}}));
    save(&mut app, "approval-long")?;
    app.approval_offset = usize::MAX / 2;
    save(&mut app, "approval-end")
}
#[test]
fn screenshot_fixtures() {
    let dir = std::env::temp_dir().join(format!("codedeck-scenes-{}", std::process::id()));
    screenshots(&dir).unwrap();
    for entry in fs::read_dir(&dir).unwrap() {
        let file = entry.unwrap().path();
        let name = file.file_name().unwrap();
        assert!(
            fs::read(&file).unwrap()
                == fs::read(
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("tests/screenshots")
                        .join(name)
                )
                .unwrap(),
            "{name:?} changed"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}
