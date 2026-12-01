use super::*;
use linux_display::Frame;
use ui::{Canvas, Palette, body_width};
const P: Palette = Palette::MINT;

// Measure the bitmap advances, including hard breaks in paths and long commands.
fn wrap(text: &str, width: i32) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        let mut used = 0;
        for token in para.split_inclusive(char::is_whitespace) {
            if used > 0 && used + body_width(token.trim_end()) > width {
                out.push(std::mem::take(&mut line));
                used = 0;
            }
            for c in token.chars() {
                let mut buf = [0; 4];
                let n = body_width(c.encode_utf8(&mut buf));
                if used + n > width {
                    out.push(std::mem::take(&mut line));
                    used = 0;
                }
                line.push(c);
                used += n;
            }
        }
        out.push(line);
    }
    out
}
fn clip(s: &str, width: i32) -> String {
    if body_width(s) <= width {
        return s.into();
    }
    let mut out = String::new();
    let mut used = body_width("...");
    for c in s.chars() {
        let mut buf = [0; 4];
        used += body_width(c.encode_utf8(&mut buf));
        if used > width {
            break;
        }
        out.push(c)
    }
    out.push_str("...");
    out
}
fn field(c: &mut Canvas<'_, Frame>, y: i32, text: &str, active: bool) {
    field_cursor(c, y, text, active, 0);
}
fn field_cursor(c: &mut Canvas<'_, Frame>, y: i32, text: &str, active: bool, cursor_tail: usize) {
    c.box_at(6, y, 308, 23, 4, P.panel);
    let mut tail = text;
    let mut width = body_width(&text[..text.len() - cursor_tail]);
    while width > 286 {
        let ch = tail.chars().next().unwrap();
        width -= body_width(&tail[..ch.len_utf8()]);
        tail = &tail[ch.len_utf8()..];
    }
    c.text(12, y + 4, &clip(tail, 296), P.ink, false);
    if active {
        c.box_at(14 + width, y + 6, 2, 12, 0, P.accent);
    }
}
const STATUS: [&str; 5] = ["!", "▶", "✓", "z", "◆"];
const STATUS_PIXELS: [[u8; 7]; 5] = [
    [8, 8, 8, 8, 8, 0, 8],
    [32, 48, 56, 60, 56, 48, 32],
    [0, 1, 3, 38, 60, 24, 0],
    [0, 62, 4, 8, 16, 62, 0],
    [8, 28, 62, 127, 62, 28, 8],
];

fn status_icon(c: &mut Canvas<'_, Frame>, x: i32, y: i32, status: usize, selected: bool) {
    let ink = if selected { P.focus_ink } else { P.ink };
    for (row, bits) in STATUS_PIXELS[status].iter().enumerate() {
        for col in 0..7 {
            if bits & (64 >> col) != 0 {
                c.box_at(x + col, y + row as i32, 1, 1, 0, ink);
            }
        }
    }
}

pub(super) fn filter_chips(c: &mut Canvas<'_, Frame>, selected: usize, counts: [usize; 5]) -> i32 {
    let mut x = 2;
    for (i, label) in FILTERS.iter().enumerate() {
        let active = selected == i;
        let label_width = if active { body_width(label) } else { 7 };
        let count = if counts[i] > 9999 {
            "10k+".into()
        } else {
            counts[i].to_string()
        };
        let badge = if i == 4 { 0 } else { body_width(&count) + 6 };
        let width = 6 + label_width + if badge > 0 { 3 + badge } else { 0 };
        c.box_at(
            x,
            1,
            width as u32,
            17,
            3,
            if active { P.accent } else { P.panel },
        );
        if active {
            c.text(x + 3, 2, label, P.focus_ink, false);
        } else {
            status_icon(c, x + 3, 6, i, false);
        }
        if badge > 0 {
            // The digits must sit wholly inside the badge: above it, the
            // selected chip's mint would swallow their tops.
            let left = x + width - badge - 2;
            c.box_at(
                left,
                2,
                badge as u32,
                15,
                3,
                if active { P.focus_detail } else { P.track },
            );
            c.text(
                left + 3,
                3,
                &count,
                if active { P.accent } else { P.ink },
                false,
            );
        }
        x += width + 2;
    }
    x
}

type Row = (String, String, &'static str);
fn list(c: &mut Canvas<'_, Frame>, rows: &[Row], selected: usize, height: i32, empty: &str) {
    list_from(c, rows, selected, height, empty, 0);
}
fn list_from(
    c: &mut Canvas<'_, Frame>,
    rows: &[Row],
    selected: usize,
    height: i32,
    empty: &str,
    offset: i32,
) {
    if rows.is_empty() {
        c.text(10, offset + 8, empty, P.muted, false);
        return;
    }
    let step = 35;
    let count = (height / step).max(1) as usize;
    let start = selected.saturating_add(1).saturating_sub(count);
    for (i, (name, detail, mark)) in rows.iter().enumerate().skip(start).take(count) {
        let y = offset + 2 + ((i - start) as i32) * step;
        let active = i == selected;
        c.row(y, 34, active);
        let ink = if active { P.focus_ink } else { P.ink };
        let muted = if active { P.focus_detail } else { P.muted };
        if let Some(status) = STATUS.iter().position(|icon| icon == mark) {
            status_icon(c, 15, y + 13, status, active);
        } else {
            c.text(12, y + 8, mark, ink, true);
        }
        c.text(32, y + 1, &clip(name, 273), ink, false);
        c.text(32, y + 16, &clip(detail, 273), muted, false);
    }
}
impl App {
    pub(super) fn draw(&mut self, frame: &mut Frame) {
        let mut c = Canvas(frame, P);
        c.clear();
        let offline = self
            .hosts
            .iter()
            .enumerate()
            .filter(|(i, _)| {
                if *i == self.active {
                    !self.status.is_empty()
                } else {
                    self.others.get(i).is_some_and(|v| !v.2.is_empty())
                }
            })
            .map(|(_, h)| h.name.as_str())
            .collect::<Vec<_>>();
        let inbox_status = if offline.is_empty() {
            String::new()
        } else {
            format!("Unavailable: {}", offline.join(", "))
        };
        let status = [
            if self.screen == Screen::Inbox {
                &inbox_status
            } else {
                self.status.as_str()
            },
            self.notice.as_str(),
            self.recording_label.as_str(),
            self.transcript.as_str(),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" / ");
        let mut status = wrap(&status, 304);
        if status == [""] {
            status.clear()
        }
        let status_lines = status.len().min(3);
        let height = 170 - 16 * status_lines as i32;
        for (i, line) in status.iter().take(status_lines).enumerate() {
            c.text(8, height + i as i32 * 16, line, P.accent, false);
        }
        if let Some(menu) = &self.menu {
            c.text(10, 4, &clip(&menu.title, 300), P.ink, true);
            let rows = menu
                .rows
                .iter()
                .map(|r| (r.label.clone(), r.detail.clone(), ">"))
                .collect::<Vec<_>>();
            list_from(&mut c, &rows, menu.index, height - 24, "No choices", 24);
            return;
        }
        match self.screen {
            Screen::Servers | Screen::Environment => {
                let mut rows: Vec<Row> = self
                    .hosts
                    .iter()
                    .map(|h| (h.name.clone(), "Environment".into(), ">"))
                    .collect();
                if self.screen == Screen::Servers {
                    rows.push(("Add environment".into(), "Connect over SSH".into(), "+"));
                    rows.push(("Device key".into(), "Public key for pairing".into(), ">"));
                }
                list(&mut c, &rows, self.selected, height, "");
            }
            Screen::Key => {
                c.text(10, 6, "Device public key", P.ink, true);
                for (i, line) in wrap(self.public_key.trim(), 294).iter().enumerate() {
                    c.text(10, 32 + (i as i32) * 16, line, P.ink, false);
                }
            }
            Screen::Archived => {
                let rows = self
                    .archived
                    .iter()
                    .map(|t| (t.title.clone(), "Enter to restore".into(), ">"))
                    .collect::<Vec<_>>();
                list(&mut c, &rows, self.selected, height, "No archived threads");
            }
            Screen::Pair | Screen::ProjectForm => {
                let environment = self.screen == Screen::Pair;
                c.text(
                    10,
                    6,
                    if environment {
                        "Add environment"
                    } else {
                        "Create project"
                    },
                    P.ink,
                    true,
                );
                c.text(
                    10,
                    35,
                    if environment {
                        "Environment name"
                    } else {
                        "Project title"
                    },
                    P.muted,
                    false,
                );
                field(&mut c, 52, &self.url, !self.code_field);
                c.text(
                    10,
                    84,
                    if environment {
                        "SSH addresses in order"
                    } else {
                        "Folder on environment"
                    },
                    P.muted,
                    false,
                );
                field(&mut c, 101, &self.code, self.code_field);
                if self.add_rx.is_some() {
                    c.text(10, 131, "Saving...", P.accent, false)
                }
            }
            Screen::Inbox => {
                let now = utc(codedeck::auth::now());
                let mut counts = [0usize; 5];
                for (_, t) in self.all_rows() {
                    counts[group(t, &now)] += 1;
                }
                filter_chips(&mut c, self.prefs.filter, counts);
                let mut rows = self
                    .inbox()
                    .into_iter()
                    .map(|(i, t)| {
                        (
                            t.title.clone(),
                            self.hosts
                                .get(i)
                                .map(|h| h.name.clone())
                                .unwrap_or_default(),
                            STATUS[group(t, &now)],
                        )
                    })
                    .collect::<Vec<_>>();
                let (i, id) = self.destination();
                let shell = if i == self.active {
                    Some(&self.shell)
                } else {
                    self.others.get(&i).map(|v| &v.1)
                };
                let project = shell
                    .and_then(|s| s.project(&id))
                    .map_or("No Project", |p| p.title.as_str());
                let env = self.hosts.get(i).map_or("", |h| h.name.as_str());
                rows.insert(0, ("New thread".into(), format!("{env} / {project}"), "+"));
                list_from(&mut c, &rows, self.selected, height - 20, "", 20);
            }
            Screen::Actions => {
                let settled = self.shell.threads.iter().any(|t| {
                    t.id == self.thread.id && t.settled_override.as_deref() == Some("settled")
                });
                let rows = [
                    "Thread settings",
                    if settled { "Unsettle" } else { "Settle" },
                    "Snooze for 1 hour",
                    "Snooze for 1 day",
                    "Snooze for 1 week",
                    "Unsnooze",
                ]
                .map(|s| (s.into(), String::new(), ">"));
                list(&mut c, &rows, self.selected, height, "");
            }
            Screen::Projects => {
                let mut rows = self
                    .shell
                    .named_projects()
                    .map(|p| (p.title.clone(), p.workspace_root.clone(), "+"))
                    .collect::<Vec<_>>();
                rows.insert(0, ("No Project".into(), "Scratch workspace".into(), "+"));
                list(&mut c, &rows, self.selected, height, "No projects");
            }
            Screen::FirstMessage => {
                let env = self
                    .hosts
                    .get(self.active)
                    .map_or("Environment", |h| h.name.as_str());
                let project = self
                    .shell
                    .project(&self.project)
                    .map_or("No Project", |p| p.title.as_str());
                for (i, label) in [
                    format!("Project    {project}"),
                    format!("Environment    {env}"),
                    String::from("Thread settings"),
                ]
                .iter()
                .enumerate()
                {
                    let y = 2 + i as i32 * 23;
                    let active = self.focus == i + 1;
                    c.box_at(6, y, 308, 21, 4, if active { P.accent } else { P.panel });
                    c.text(
                        12,
                        y + 2,
                        &clip(label, 275),
                        if active { P.focus_ink } else { P.ink },
                        false,
                    );
                    c.text(
                        295,
                        y + 2,
                        ">",
                        if active { P.focus_ink } else { P.muted },
                        false,
                    );
                }
                c.text(
                    10,
                    75,
                    "First message   /   Tab for options",
                    P.muted,
                    false,
                );
                field_cursor(&mut c, 94, &self.draft, self.focus == 0, self.cursor_tail);
            }
            Screen::Thread => {
                if let Some((r, item)) = self.approval() {
                    let label = format!("Approve {}", r.kind);
                    let detail = item.and_then(|i| {
                        i.input
                            .as_ref()
                            .or(i.file_name.as_ref())
                            .or(i.prompt.as_ref())
                            .or(i.text.as_ref())
                            .or(i.title.as_ref())
                    });
                    let lines = wrap(
                        detail.map_or("Awaiting request details", String::as_str),
                        294,
                    );
                    c.panel(4, 3, 312, (height - 7) as u32, false);
                    c.text(12, 8, &ui::fit(&label, 295, true), P.accent, true);
                    let count = ((height - 60) / 16) as usize;
                    self.approval_offset =
                        self.approval_offset.min(lines.len().saturating_sub(count));
                    for (i, line) in lines
                        .iter()
                        .skip(self.approval_offset)
                        .take(count)
                        .enumerate()
                    {
                        c.text(12, 34 + i as i32 * 16, line, P.ink, false)
                    }
                    c.text(
                        12,
                        height - 25,
                        "Y  Accept       A  Session       D  Decline",
                        P.accent,
                        false,
                    );
                    return;
                }
                let mut lines = Vec::new();
                for i in &self.thread.items {
                    let (tag, text) = match i.kind.as_str() {
                        "user_message" => ("You", i.text.clone().unwrap_or_default()),
                        "assistant_message" => (
                            if i.streaming == Some(true) {
                                "Agent *"
                            } else {
                                "Agent"
                            },
                            i.text.clone().unwrap_or_default(),
                        ),
                        "command_execution" => (
                            "$",
                            format!(
                                "{}{}",
                                i.input
                                    .as_deref()
                                    .or(i.title.as_deref())
                                    .unwrap_or("Command"),
                                i.exit_code
                                    .map_or(String::new(), |n| format!("  [exit {n}]"))
                            ),
                        ),
                        "file_change" => (
                            "File",
                            format!(
                                "{}  +{} -{}",
                                i.file_name
                                    .as_deref()
                                    .or(i.title.as_deref())
                                    .unwrap_or("Change"),
                                i.additions.unwrap_or(0),
                                i.deletions.unwrap_or(0)
                            ),
                        ),
                        _ => continue,
                    };
                    for (n, s) in wrap(&text, 249).into_iter().enumerate() {
                        lines.push((if n == 0 { tag } else { "" }, s))
                    }
                }
                let count = ((height - 25) / 16) as usize;
                self.tail = lines.len().saturating_sub(count);
                for (i, (label, line)) in lines
                    .iter()
                    .skip(self.top.unwrap_or(self.tail).min(self.tail))
                    .take(count)
                    .enumerate()
                {
                    let y = 2 + i as i32 * 16;
                    c.text(7, y, label, P.accent, false);
                    c.text(60, y, line, P.ink, false);
                }
                if lines.is_empty() {
                    c.text(
                        8,
                        6,
                        if self.thread.ready {
                            "No messages"
                        } else {
                            "Loading thread..."
                        },
                        P.muted,
                        false,
                    )
                }
                field_cursor(&mut c, height - 24, &self.draft, true, self.cursor_tail);
                if self.draft.is_empty() && self.recording.is_none() {
                    c.text(
                        21,
                        height - 20,
                        "Hold Fn+Enter to talk   /   Tab for actions",
                        P.muted,
                        false,
                    );
                }
            }
        }
    }
}
