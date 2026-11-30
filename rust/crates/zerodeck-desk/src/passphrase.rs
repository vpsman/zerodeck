use input::Key;
use linux_display::Frame;
use std::{
    io::{self, Write},
    mem,
    process::Stdio,
    thread::{self, JoinHandle},
};
use ui::{Canvas, body_width};

#[derive(Default, PartialEq)]
pub enum Step {
    #[default]
    Current,
    New,
    Confirm,
    Busy,
    Done,
    Failed,
}

#[derive(Default)]
pub struct Change {
    pub step: Step,
    field: String,
    current: String,
    new: String,
    visible: bool,
    pub message: String,
    worker: Option<JoinHandle<io::Result<std::process::Output>>>,
}

fn run(current: String, new: String) -> io::Result<std::process::Output> {
    let mut child = ui::device::timed("/usr/bin/zerodeck-unlock", "90")
        .arg("change-passphrase")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut pipe = child.stdin.take().unwrap();
    let written = writeln!(pipe, "{current}\n{new}");
    drop(pipe);
    drop(current);
    drop(new);
    let output = child.wait_with_output()?;
    written?;
    Ok(output)
}

impl Change {
    pub fn busy(&self) -> bool {
        self.step == Step::Busy
    }

    pub fn poll(&mut self) -> bool {
        if !self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
            return false;
        }
        let result = self
            .worker
            .take()
            .unwrap()
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("Passphrase helper stopped")));
        match result {
            Ok(out) => match out.status.code() {
                Some(0) => self.step = Step::Done,
                Some(2) => {
                    self.step = Step::Current;
                    self.message = "Incorrect current passphrase.".into();
                }
                Some(3) => {
                    self.step = Step::Current;
                    self.message = "New passphrase needs 8 characters.".into();
                }
                _ => {
                    self.step = Step::Failed;
                    self.message = String::from_utf8_lossy(&out.stderr)
                        .trim()
                        .trim_start_matches("zerodeck-unlock: ")
                        .into();
                }
            },
            Err(e) => {
                self.step = Step::Failed;
                self.message = e.to_string();
            }
        }
        true
    }

    // Returning true closes the flow and drops all remaining input.
    pub fn key(&mut self, key: Key) -> bool {
        if self.busy() {
            return false;
        }
        if key == Key::Escape || matches!(self.step, Step::Done | Step::Failed) {
            return matches!(key, Key::Enter | Key::Escape);
        }
        match key {
            Key::Text(c @ ' '..='~') => {
                self.field.push(c);
                self.message.clear();
            }
            Key::Backspace => {
                self.field.pop();
            }
            Key::Tab => self.visible = !self.visible,
            Key::Enter => {
                self.visible = false;
                self.message.clear();
                match self.step {
                    Step::Current if !self.field.is_empty() => {
                        self.current = mem::take(&mut self.field);
                        self.step = Step::New;
                    }
                    Step::New if self.field.len() < 8 => {
                        self.message = "Use at least 8 characters.".into()
                    }
                    Step::New => {
                        self.new = mem::take(&mut self.field);
                        self.step = Step::Confirm;
                    }
                    Step::Confirm if self.new != self.field => {
                        self.new.clear();
                        self.field.clear();
                        self.step = Step::New;
                        self.message = "No match. Choose a passphrase again.".into();
                    }
                    Step::Confirm => {
                        self.field = String::new();
                        let current = mem::take(&mut self.current);
                        let new = mem::take(&mut self.new);
                        match thread::Builder::new().spawn(move || run(current, new)) {
                            Ok(worker) => {
                                self.worker = Some(worker);
                                self.step = Step::Busy;
                            }
                            Err(e) => {
                                self.step = Step::Failed;
                                self.message = e.to_string();
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        false
    }

    pub fn draw(&self, c: &mut Canvas<'_, Frame>) {
        let p = c.1;
        let (title, detail) = match self.step {
            Step::Current => ("Disk passphrase", "Enter your current passphrase."),
            Step::New => ("New passphrase", "Use at least 8 characters."),
            Step::Confirm => ("Confirm passphrase", "Type the new passphrase again."),
            Step::Busy => ("Changing passphrase", "This takes a few seconds."),
            Step::Done => ("Passphrase changed", "Use the new passphrase at boot."),
            Step::Failed => ("Change failed", self.message.as_str()),
        };
        c.text(18, 12, title, p.accent, true);
        let mut line = String::new();
        let mut y = 42;
        for ch in detail.chars() {
            line.push(ch);
            if ch == '\n' || body_width(&line) > 284 {
                line.pop();
                c.text(18, y, &line, p.ink, false);
                y += 18;
                line.clear();
                if y > 115 {
                    break;
                }
                if ch != '\n' {
                    line.push(ch);
                }
            }
        }
        c.text(18, y, &line, p.ink, false);
        if matches!(self.step, Step::Done | Step::Failed) {
            c.text(18, 144, "Enter to return to Settings", p.muted, false);
            return;
        }
        if self.busy() {
            return;
        }
        c.box_at(18, 82, 284, 31, 4, p.panel);
        c.box_at(18, 111, 280, 2, 0, p.accent);
        let width = if self.visible {
            let (tail, width) = visible_tail(&self.field, 264);
            c.text(26, 90, tail, p.ink, false);
            width
        } else {
            let n = self.field.len().min(37) as i32;
            for i in 0..n {
                c.box_at(26 + i * 7, 96, 4, 4, 1, p.ink);
            }
            n * 7
        };
        c.box_at(27 + width, 90, 1, 15, 0, p.accent);
        c.text(18, 118, &self.message, p.ink, false);
        let toggle = if self.visible {
            "Tab hides"
        } else {
            "Tab shows"
        };
        c.text(
            18,
            144,
            &format!("{toggle}    Esc cancels    Enter continues"),
            p.muted,
            false,
        );
    }
}

pub(crate) fn visible_tail(value: &str, limit: i32) -> (&str, i32) {
    let mut width = 0;
    let mut start = value.len();
    for (i, ch) in value.char_indices().rev() {
        let w = body_width(&value[i..i + ch.len_utf8()]);
        if width + w > limit {
            break;
        }
        width += w;
        start = i;
    }
    (&value[start..], width)
}
