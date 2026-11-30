//! Local passphrase entry and encryption progress on the initramfs console.

use input::{Key, Keyboard};
use linux_display::{Frame, Lcd};
use std::{fs, io, os::fd::AsRawFd, path::Path, time::Duration};
use ui::{Canvas, Palette, body_width, console::Vt};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prompt {
    Unlock,
    Choose,
    Confirm,
}

enum Page<'a> {
    Field(Prompt, &'a str, bool, Option<&'a str>),
    Recovery(&'a str),
    Status(&'a str, &'a str, Option<f32>),
    Failed(&'a str),
}

pub struct Screen {
    _vt: Vt,
    lcd: Lcd,
    keys: Keyboard,
    frame: Frame,
}

impl Screen {
    /// Take the LCD (console in graphics mode) and grab the keyboard.
    pub fn open() -> io::Result<Screen> {
        let screen = Self {
            _vt: Vt::graphics()?,
            lcd: Lcd::open()?,
            keys: Keyboard::open()?,
            frame: Frame::default(),
        };
        let _ = ui::device::light(ui::device::Settings::default().brightness);
        Ok(screen)
    }

    fn draw(&mut self, page: Page<'_>) {
        render(&mut self.frame, page);
        self.lcd.flush(&mut self.frame);
    }

    fn presses(&mut self) -> Vec<(input::Press, bool)> {
        let mut fd = libc::pollfd {
            fd: self.keys.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // fd describes one live keyboard for the duration of poll.
        if unsafe { libc::poll(&mut fd, 1, 40) } > 0 {
            if fd.revents & libc::POLLIN != 0
                && let Ok(keys) = self.keys.presses_with_repeat()
            {
                return keys;
            }
            // A disconnected device stays readable. Keep servicing USB unlock.
            std::thread::sleep(Duration::from_millis(40));
        }
        Vec::new()
    }

    /// Collect one non-empty line or stop when USB unlock succeeds.
    pub fn ask(
        &mut self,
        prompt: Prompt,
        error: Option<&str>,
        stop: &dyn Fn() -> bool,
    ) -> Option<String> {
        let mut text = String::new();
        let mut visible = false;
        let mut dirty = true;
        while !stop() {
            if dirty {
                self.draw(Page::Field(
                    prompt,
                    &text,
                    visible,
                    error.filter(|_| text.is_empty()),
                ));
                dirty = false;
            }
            for (press, repeat) in self.presses() {
                if stop() {
                    return None;
                }
                match press.key {
                    Key::Text(c) => text.push(c),
                    Key::Enter if !repeat && !text.is_empty() => return Some(text),
                    Key::Tab if !repeat => visible = !visible,
                    Key::Backspace => {
                        text.pop();
                    }
                    Key::Escape => text.clear(),
                    _ => continue,
                }
                dirty = true;
            }
        }
        None
    }

    fn wait_enter(&mut self) {
        while !self
            .presses()
            .iter()
            .any(|(p, repeat)| p.key == Key::Enter && !repeat)
        {}
    }

    pub fn recovery_key(&mut self, key: &str) {
        self.draw(Page::Recovery(key));
        self.wait_enter();
    }

    pub fn status(&mut self, title: &str, detail: &str, progress: Option<f32>) {
        self.draw(Page::Status(title, detail, progress));
    }

    pub fn handoff(mut self) -> ! {
        self.status("Starting", "Opening the desk", None);
        // Keep tty1 in graphics mode until the desk paints over this frame.
        // The kernel closes the devices on exit without running Vt::drop.
        std::process::exit(0);
    }

    pub fn failed(&mut self, message: &str) {
        self.draw(Page::Failed(message));
        self.wait_enter();
    }
}

fn paragraph(c: &mut Canvas<'_, Frame>, mut y: i32, text: &str, lines: usize) {
    let mut rest = text.trim();
    for index in 0..lines {
        if rest.is_empty() {
            break;
        }
        let mut end = 0;
        let mut space = None;
        let mut width = 0;
        for (at, ch) in rest.char_indices() {
            width += body_width(&rest[at..at + ch.len_utf8()]);
            if width > 284 {
                break;
            }
            end = at + ch.len_utf8();
            if ch.is_whitespace() {
                space = Some(at);
            }
            if ch == '\n' {
                break;
            }
        }
        if end < rest.len() {
            end = space.unwrap_or(end);
        }
        let line = rest[..end].trim_end();
        rest = rest[end..].trim_start();
        if index + 1 == lines && !rest.is_empty() {
            let mut clipped = line.to_owned();
            while body_width(&clipped) + body_width("...") > 284 {
                clipped.pop();
            }
            clipped.push_str("...");
            c.text(18, y, &clipped, c.1.ink, false);
        } else {
            c.text(18, y, line, c.1.ink, false);
        }
        y += 17;
    }
}

fn render(frame: &mut Frame, page: Page<'_>) {
    let p = Palette::DEFAULT;
    let mut c = Canvas(frame, p);
    c.clear();
    match page {
        Page::Field(prompt, text, visible, error) => {
            let (title, detail) = match prompt {
                Prompt::Unlock => ("Unlock card", "Enter passphrase or recovery key"),
                Prompt::Choose => (
                    "Choose a passphrase",
                    "This card will be encrypted. You'll need the passphrase at every boot.",
                ),
                Prompt::Confirm => ("Confirm passphrase", "Type your passphrase again."),
            };
            c.text(18, 12, title, p.accent, true);
            paragraph(&mut c, 40, detail, 2);
            c.box_at(18, 82, 284, 31, 4, p.panel);
            c.box_at(18, 111, 280, 2, 0, p.accent);
            let x = if visible {
                let mut width = 0;
                let mut start = text.len();
                for (i, ch) in text.char_indices().rev() {
                    let w = body_width(&text[i..i + ch.len_utf8()]);
                    if width + w > 264 {
                        break;
                    }
                    width += w;
                    start = i;
                }
                c.text(26, 90, &text[start..], p.ink, false);
                26 + width
            } else {
                let n = text.len().min(37) as i32;
                for i in 0..n {
                    c.box_at(26 + i * 7, 96, 4, 4, 1, p.ink);
                }
                26 + n * 7
            };
            c.box_at(x + 1, 90, 1, 15, 0, p.accent);
            if let Some(message) = error {
                paragraph(&mut c, 117, message, 1);
            }
            let hint = if visible { "Tab hides" } else { "Tab shows" };
            c.text(
                18,
                144,
                &format!("{hint}    Esc clears    Enter continues"),
                p.muted,
                false,
            );
        }
        Page::Recovery(key) => {
            c.text(18, 10, "Recovery key", p.accent, true);
            paragraph(
                &mut c,
                36,
                "Write this down. It unlocks the card if you forget the passphrase.",
                2,
            );
            let split = key
                .match_indices('-')
                .nth(3)
                .map_or(key.len(), |(i, _)| i + 1);
            c.text(18, 81, &key[..split], p.ink, true);
            c.text(18, 105, &key[split..], p.ink, true);
            c.text(18, 144, "Enter continues", p.muted, false);
        }
        Page::Status(title, detail, progress) => {
            c.text(18, 22, title, p.accent, true);
            paragraph(&mut c, 55, detail, 3);
            if let Some(progress) = progress {
                let amount = progress.clamp(0.0, 1.0);
                c.box_at(18, 129, 284, 6, 0, p.track);
                c.box_at(18, 129, (284.0 * amount).round() as u32, 6, 0, p.accent);
                c.text(18, 141, &format!("{:.0}%", amount * 100.0), p.ink, false);
            } else {
                c.text(18, 129, "Please wait...", p.muted, false);
            }
        }
        Page::Failed(message) => {
            c.text(18, 12, "Card unlock failed", p.accent, true);
            paragraph(&mut c, 43, message, 5);
            c.text(18, 144, "Enter restarts", p.muted, false);
        }
    }
}

pub fn screenshots(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    use Page::*;
    let mut frame = Frame::default();
    for (name, page) in [
        ("unlock", Field(Prompt::Unlock, "", false, None)),
        (
            "unlock-masked",
            Field(Prompt::Unlock, "mint coast", false, None),
        ),
        (
            "unlock-visible",
            Field(Prompt::Unlock, "mint coast", true, None),
        ),
        (
            "unlock-error",
            Field(Prompt::Unlock, "", false, Some("Wrong passphrase")),
        ),
        ("choose", Field(Prompt::Choose, "", false, None)),
        (
            "choose-error",
            Field(Prompt::Choose, "", false, Some("Use at least 8 characters")),
        ),
        ("confirm", Field(Prompt::Confirm, "", false, None)),
        (
            "confirm-error",
            Field(Prompt::Confirm, "", false, Some("Passphrases do not match")),
        ),
        (
            "recovery-key",
            Recovery("k7m2-x9qd-t3wf-r6hn-v4pc-j8sz-y2bg-f5da"),
        ),
        (
            "checking",
            Status("Checking passphrase", "Unlocking the card.", None),
        ),
        (
            "encrypting",
            Status(
                "Encrypting card",
                "Keep the device connected to power.",
                Some(0.42),
            ),
        ),
        ("failed", Failed("Could not open the encrypted partition.")),
    ] {
        render(&mut frame, page);
        frame.png(&dir.join(format!("{name}.png")))?;
    }
    Ok(())
}
