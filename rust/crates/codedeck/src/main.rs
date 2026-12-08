//! `codedeck`: the command-line face of CodeDeck, for pairing and testing.

mod app;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use codedeck::commands::{self, Decision};
use codedeck::model::{Item, Shell, Thread};
use codedeck::{Event, Host, Session, Store, auth};

const USAGE: &str = "usage: codedeck [--hosts FILE] [--host NAME] COMMAND
  pair URL [CODE]              pair with a server (URL may be a pairing link)
  key                          show device public key
  add NAME [--jump JUMP] ADDRESS...
  project PATH TITLE           create a project
  archive THREAD | unarchive THREAD
  voice-status                 show the environment transcription model and state
  hosts                        list paired servers
  forget NAME                  drop a paired server
  threads                      list threads
  watch THREAD                 follow a thread
  say THREAD TEXT...           send a message
  approve THREAD REQUEST [accept|session|decline|cancel] [FEEDBACK...]
  stop THREAD                  interrupt the active run
  new PROJECT TEXT...          start a thread";

const WAIT: Duration = Duration::from_secs(20);

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("codedeck: {e}");
            ExitCode::FAILURE
        }
    }
}

fn default_store() -> PathBuf {
    if let Some(p) = std::env::var_os("CODEDECK_HOSTS") {
        return p.into();
    }
    // On the device, keep pairings on the data partition, which updates
    // keep; the root filesystem is replaced on every update.
    if cfg!(all(target_arch = "aarch64", target_os = "linux")) {
        return "/data/codedeck/hosts".into();
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| ".".into());
    home.join(".config/codedeck/hosts")
}

fn run(mut args: Vec<String>) -> Result<(), String> {
    let mut store = Store::new(default_store());
    if args.is_empty() {
        return app::run(store).map_err(|e| e.to_string());
    }
    if let [flag, dir] = args.as_slice()
        && flag == "--screenshot"
    {
        return app::screenshots(std::path::Path::new(dir)).map_err(|e| e.to_string());
    }
    let mut host_name: Option<String> = None;
    while let Some(flag) = args.first().filter(|a| a.starts_with("--")).cloned() {
        args.remove(0);
        let value = if args.is_empty() {
            return Err(USAGE.into());
        } else {
            args.remove(0)
        };
        match flag.as_str() {
            "--hosts" => store = Store::new(value),
            "--host" => host_name = Some(value),
            _ => return Err(USAGE.into()),
        }
    }
    let cmd = if args.is_empty() {
        return Err(USAGE.into());
    } else {
        args.remove(0)
    };
    let arg = |i: usize| args.get(i).cloned().ok_or_else(|| USAGE.to_string());
    let rest = |i: usize| args.get(i..).map(|r| r.join(" ")).unwrap_or_default();

    match cmd.as_str() {
        "key" => {
            print!(
                "{}",
                codedeck::ssh::key(store.root()).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        "add" => {
            let name = arg(0)?;
            let (jump, start) = if args.get(1).is_some_and(|x| x == "--jump") {
                (Some(arg(2)?), 3)
            } else {
                (None, 1)
            };
            codedeck::ssh::add(store.root(), &name, args[start..].to_vec(), jump)
                .map_err(|e| e.to_string())
        }
        "archive" | "unarchive" => call(
            &store,
            host_name.as_deref(),
            commands::archive(&arg(0)?, cmd == "archive"),
        ),
        "project" => call(
            &store,
            host_name.as_deref(),
            commands::create_project(&arg(0)?, &rest(1)),
        ),
        "pair" => {
            let url = arg(0)?;
            let (url, code) = match (auth::split_pairing_url(&url), args.get(1)) {
                (_, Some(code)) => (url, code.clone()),
                (Some((base, code)), None) => (base, code),
                (None, None) => return Err("give the pairing code too".into()),
            };
            let label = format!("CodeDeck on {}", hostname());
            let host = auth::pair(&url, &code, &label).map_err(|e| e.to_string())?;
            store
                .add(&host)
                .map_err(|e| format!("{}: {e}", store.path().display()))?;
            println!("paired with {} ({})", host.name, host.url);
            Ok(())
        }
        "hosts" => {
            for h in store.environments().map_err(|e| e.to_string())? {
                if h.url.starts_with("env:") {
                    println!("{}\tSSH", h.name);
                    continue;
                }
                let days = h.expires.saturating_sub(auth::now()) / 86_400;
                println!("{}\t{}\t{} days left", h.name, h.url, days);
            }
            Ok(())
        }
        "forget" => {
            let host = pick(&store, Some(&arg(0)?))?;
            if let Some(path) = host.url.strip_prefix("env:") {
                return codedeck::ssh::forget(std::path::Path::new(path))
                    .map_err(|e| e.to_string());
            }
            store.remove(&host.url).map_err(|e| e.to_string())
        }
        "projects" => {
            let shell = snapshot(pick(&store, host_name.as_deref())?)?;
            for p in shell.projects {
                println!("{}\t{}\t{}", p.id, p.title, p.workspace_root);
            }
            Ok(())
        }
        "archived" => {
            let (session, events) = connect(pick(&store, host_name.as_deref())?)?;
            let snapshot = query(
                &session,
                &events,
                "orchestration.getArchivedShellSnapshot",
                serde_json::json!({}),
            )?;
            if let Some(rows) = snapshot["threads"].as_array() {
                for row in rows {
                    println!(
                        "{}\t{}",
                        row["id"].as_str().unwrap_or(""),
                        row["title"].as_str().unwrap_or("")
                    );
                }
            }
            Ok(())
        }
        "voice-status" => {
            let (session, _events) = connect(pick(&store, host_name.as_deref())?)?;
            let host = session.voice_host().ok_or("Environment went offline")?;
            let status = auth::voice_status(&host).map_err(|e| e.to_string())?;
            let auth = format!("Bearer {}", host.token);
            let keys = codedeck::http::get(
                &host.base().map_err(|e| e.to_string())?,
                "/api/voice/cloud/keys",
                &[("Authorization", &auth)],
            )
            .and_then(|r| r.json())
            .ok();
            let providers = ["openai", "xai", "openrouter"]
                .map(|p| (p, keys.as_ref().and_then(|v| v[p].as_bool())));
            println!(
                "{}",
                serde_json::json!({"cloud":providers,"model":status["model"],"state":status["state"],"supported":status["supported"],"reason":status["reason"]})
            );
            Ok(())
        }
        "threads" => {
            let hosts = if host_name.is_some() {
                vec![pick(&store, host_name.as_deref())?]
            } else {
                store.environments().map_err(|e| e.to_string())?
            };
            let jobs: Vec<_> = hosts
                .into_iter()
                .map(|h| {
                    std::thread::spawn(move || {
                        let name = h.name.clone();
                        (name, snapshot(h))
                    })
                })
                .collect();
            let mut rows = Vec::new();
            for job in jobs {
                let (name, shell) = job.join().map_err(|_| "environment worker stopped")?;
                match shell {
                    Ok(shell) => rows.extend(shell.inbox().map(|t| {
                        (
                            t.updated_at.clone(),
                            format!("{}  {}  {}  {}", name, t.id, t.status, t.title),
                        )
                    })),
                    Err(e) => eprintln!("{name} offline: {e}"),
                }
            }
            rows.sort_by(|a, b| b.0.cmp(&a.0));
            for (_, line) in rows {
                println!("{line}");
            }
            Ok(())
        }
        "watch" => {
            let thread_id = arg(0)?;
            let (session, events) = connect(pick(&store, host_name.as_deref())?)?;
            let (method, payload) = commands::subscribe_thread(&thread_id);
            let sub = session.subscribe(method, payload);
            let mut thread = Thread::new(&thread_id);
            let mut shown: HashMap<String, String> = HashMap::new();
            loop {
                match events
                    .recv()
                    .map_err(|_| "connection thread ended".to_string())?
                {
                    Event::Item { sub: s, value } if s == sub => {
                        if thread.apply(&value) {
                            for item in &thread.items {
                                let line = render(&thread, item);
                                if shown.get(&item.id) != Some(&line) && !line.is_empty() {
                                    println!("{line}");
                                    shown.insert(item.id.clone(), line);
                                }
                            }
                        }
                    }
                    Event::SubscriptionFailed { error, .. } => return Err(error.to_string()),
                    Event::Disconnected { reason, paired } => {
                        eprintln!("-- {reason}");
                        if !paired {
                            return Err(reason);
                        }
                    }
                    Event::Connected => eprintln!("-- connected"),
                    _ => {}
                }
            }
        }
        "say" => call(
            &store,
            host_name.as_deref(),
            commands::send_message(&arg(0)?, &rest(1)),
        ),
        "approve" => {
            let decision = match args.get(2) {
                Some(d) => Decision::parse(d).ok_or_else(|| USAGE.to_string())?,
                None => Decision::Accept,
            };
            let feedback = rest(3);
            call(
                &store,
                host_name.as_deref(),
                commands::respond(&arg(0)?, &arg(1)?, decision, Some(&feedback)),
            )
        }
        "stop" => {
            let thread_id = arg(0)?;
            let (session, events) = connect(pick(&store, host_name.as_deref())?)?;
            let (method, payload) = commands::subscribe_thread(&thread_id);
            let sub = session.subscribe(method, payload);
            let mut thread = Thread::new(&thread_id);
            wait_for(
                &events,
                |e| matches!(e, Event::Item { sub: s, value } if *s == sub && { thread.apply(value); thread.ready }),
            )?;
            let run = thread.active_run().ok_or("nothing is running")?.id.clone();
            let (method, payload) = commands::interrupt(&thread_id, &run);
            reply(&session, &events, method, payload)
        }
        "new" => {
            let (session, events) = connect(pick(&store, host_name.as_deref())?)?;
            let mut project = arg(0)?;
            if project == "-" {
                project = query(
                    &session,
                    &events,
                    "projects.ensureScratch",
                    serde_json::json!({}),
                )?["projectId"]
                    .as_str()
                    .ok_or("missing scratch project")?
                    .into();
            }
            let config = query(&session, &events, "server.getConfig", serde_json::json!({}))?;
            let model = commands::model(&config).ok_or("no enabled provider model")?;
            let text = rest(1);
            if text.trim().is_empty() {
                return Err("enter a first message".into());
            }
            let (thread_id, (method, payload)) = commands::launch_thread(
                &project,
                &text,
                Some(model),
                commands::DEFAULT_RUNTIME_MODE,
            );
            reply(&session, &events, method, payload)?;
            println!("{thread_id}");
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

fn snapshot(host: Host) -> Result<Shell, String> {
    let (session, events) = connect(host)?;
    let (method, payload) = commands::subscribe_shell();
    let id = session.subscribe(method, payload);
    let mut shell = Shell::default();
    wait_for(
        &events,
        |e| matches!(e, Event::Item{sub,value} if *sub==id && { shell.apply(value); shell.ready }),
    )?;
    Ok(shell)
}

fn pick(store: &Store, name: Option<&str>) -> Result<Host, String> {
    let hosts = store.environments().map_err(|e| e.to_string())?;
    match name {
        Some(n) => hosts
            .into_iter()
            .find(|h| h.name == n || h.url == n)
            .ok_or_else(|| format!("no paired server called {n}")),
        None => {
            let mut hosts = hosts.into_iter();
            match (hosts.next(), hosts.next()) {
                (Some(h), None) => Ok(h),
                (None, _) => Err("no paired servers; run `codedeck pair URL CODE`".into()),
                (Some(_), Some(_)) => Err("several paired servers; choose one with --host".into()),
            }
        }
    }
}

fn connect(host: Host) -> Result<(Session, Receiver<Event>), String> {
    let (session, events) = Session::start(host, Arc::new(|| {})).map_err(|e| e.to_string())?;
    match events.recv_timeout(WAIT) {
        Ok(Event::Connected) => Ok((session, events)),
        Ok(Event::Disconnected { reason, .. }) => Err(reason),
        Ok(_) | Err(_) => Err("timed out connecting".into()),
    }
}

fn call(
    store: &Store,
    host: Option<&str>,
    (method, payload): (&str, serde_json::Value),
) -> Result<(), String> {
    let (session, events) = connect(pick(store, host)?)?;
    reply(&session, &events, method, payload)
}

fn reply(
    session: &Session,
    events: &Receiver<Event>,
    method: &str,
    payload: serde_json::Value,
) -> Result<(), String> {
    query(session, events, method, payload).map(|_| ())
}

fn query(
    session: &Session,
    events: &Receiver<Event>,
    method: &str,
    payload: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let id = session.call(method, payload);
    let mut result = None;
    wait_for(events, |e| match e {
        Event::Reply { call, result: r } if *call == id => {
            result = Some(r.clone());
            true
        }
        _ => false,
    })?;
    result.unwrap().map_err(|e| e.to_string())
}

fn wait_for(events: &Receiver<Event>, mut done: impl FnMut(&Event) -> bool) -> Result<(), String> {
    let until = Instant::now() + WAIT;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match events.recv_timeout(left) {
            Ok(e) if done(&e) => return Ok(()),
            Ok(Event::SubscriptionFailed { error, .. }) => return Err(error.to_string()),
            Ok(Event::Disconnected { reason, .. }) => return Err(reason),
            Ok(_) => {}
            Err(_) => return Err("timed out waiting for the server".into()),
        }
    }
}

fn render(thread: &Thread, item: &Item) -> String {
    let text = || item.text.as_deref().unwrap_or_default().trim().to_string();
    match item.kind.as_str() {
        "user_message" => format!("> {}", text()),
        "assistant_message" if item.streaming != Some(true) => text(),
        "command_execution" => {
            let input = item.input.as_deref().unwrap_or_default();
            match item.exit_code {
                Some(code) => format!("$ {input}  [{code}]"),
                None => format!("$ {input}  [{}]", item.status),
            }
        }
        "file_change" => format!(
            "~ {}  [{}]",
            item.file_name.as_deref().unwrap_or_default(),
            item.status
        ),
        "approval_request" if item.status == "waiting" => format!(
            "? {} {}  (codedeck approve THREAD {} accept)",
            item.request_kind.as_deref().unwrap_or("request"),
            thread.request_detail(item),
            item.request_id.as_deref().unwrap_or_default()
        ),
        "approval_request" => format!(
            "? {} {}  [{}]",
            item.request_kind.as_deref().unwrap_or("request"),
            item.prompt.as_deref().unwrap_or_default(),
            item.status
        ),
        _ => String::new(),
    }
}

fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "device".into())
}
