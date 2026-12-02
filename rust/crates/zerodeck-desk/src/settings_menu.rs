use crate::{bluetooth::Bluetooth, sound};
use Adjustment::*;
use std::{
    io,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use ui::device::Adjustment;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Display,
    Security,
    System,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Bluetooth,
    Output,
    Adjust(Adjustment),
    Mic,
    Vpn,
    Ethernet,
    Group(Group),
    Hdmi,
    Pin,
    Passphrase,
    Date,
    Timezone,
    BootSlot,
    About,
}
impl Row {
    pub fn list(group: Option<Group>) -> &'static [Self] {
        match group {
            None => &[
                Self::Bluetooth,
                Self::Output,
                Self::Adjust(Volume),
                Self::Adjust(Brightness),
                Self::Mic,
                Self::Vpn,
                Self::Ethernet,
                Self::Group(Group::Display),
                Self::Group(Group::Security),
                Self::Group(Group::System),
            ],
            Some(Group::Display) => &[
                Self::Adjust(Dim),
                Self::Adjust(Blank),
                Self::Adjust(Sleep),
                Self::Hdmi,
            ],
            Some(Group::Security) => &[Self::Pin, Self::Adjust(AutoLock), Self::Passphrase],
            Some(Group::System) => &[
                Self::Date,
                Self::Timezone,
                Self::Adjust(RepeatDelay),
                Self::Adjust(RepeatRate),
                Self::BootSlot,
                Self::About,
            ],
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Bluetooth => "Bluetooth",
            Self::Output => "Audio output",
            Self::Adjust(Volume) => "Volume",
            Self::Adjust(Brightness) => "Brightness",
            Self::Mic => "Microphone",
            Self::Ethernet => "Ethernet",
            Self::Vpn => "VPN",
            Self::Group(Group::Display) => "Display & sleep",
            Self::Group(Group::Security) => "Security",
            Self::Group(Group::System) => "System",
            Self::Adjust(Dim) => "Dim after",
            Self::Adjust(Blank) => "Blank after",
            Self::Adjust(Sleep) => "Sleep after",
            Self::Hdmi => "HDMI resolution",
            Self::Pin => "Lock passcode",
            Self::Adjust(AutoLock) => "Auto-lock",
            Self::Passphrase => "Disk passphrase",
            Self::Date => "Local time",
            Self::Timezone => "Timezone",
            Self::Adjust(RepeatDelay) => "Key repeat delay",
            Self::Adjust(RepeatRate) => "Key repeat rate",
            Self::BootSlot => "Boot slot",
            Self::About => "About",
        }
    }
}
#[derive(Default)]
pub struct Reading {
    pub value: Option<String>,
    job: Option<JoinHandle<io::Result<String>>>,
    next: Option<Instant>,
}
impl Reading {
    pub fn refresh(&mut self) {
        self.next = None;
    }
    pub fn poll(&mut self, read: fn() -> io::Result<String>) -> bool {
        if self.job.as_ref().is_some_and(|j| j.is_finished()) {
            if let Ok(Ok(value)) = self.job.take().unwrap().join() {
                self.value = Some(value);
            }
            self.next = Some(Instant::now() + Duration::from_secs(5));
            return true;
        }
        if self.job.is_none() && self.next.is_none_or(|t| Instant::now() >= t) {
            self.job = Some(thread::spawn(read));
        }
        false
    }
    pub fn label(&self) -> String {
        self.value.as_deref().unwrap_or("...").into()
    }
}
pub fn bluetooth() -> io::Result<String> {
    let mut bt = Bluetooth::default();
    bt.refresh()?;
    Ok(bt
        .devices
        .iter()
        .find(|d| d.connected)
        .map_or(if bt.powered { "Not connected" } else { "Off" }, |d| {
            d.name.as_str()
        })
        .into())
}
pub fn route(input: bool) -> io::Result<String> {
    Ok(sound::nodes(input)?
        .into_iter()
        .find(|n| n.active)
        .map_or_else(
            || "None".into(),
            |n| match n.label.as_str() {
                "Built-in: speaker" => "Speaker".into(),
                "Built-in: headphones" => "Headphones".into(),
                _ => n.label,
            },
        ))
}
