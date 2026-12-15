//! Native input boundary shared by the controller and receiver.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    pub id: String,
    pub origin: Point,
    pub size: Size,
    pub scale_percent: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Button {
    Left,
    Right,
    Middle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capture {
    Move { at: Point, delta: Point },
    Key { code: u16, down: bool, repeat: bool },
    Button { button: Button, down: bool },
    Scroll { x: i32, y: i32 },
    Lost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Injection {
    Move {
        at: Point,
        drag: Option<Button>,
    },
    Key {
        code: u16,
        down: bool,
    },
    Button {
        button: Button,
        down: bool,
        at: Point,
    },
    Scroll {
        x: i32,
        y: i32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    Pass,
    Suppress,
    Park(Point),
}

pub type Hook = Arc<dyn Fn(Capture) -> Disposition + Send + Sync>;

pub trait CaptureGuard: Send {}

pub trait InputPlatform: Send + Sync {
    fn primary_screen(&self) -> Result<Screen, String>;
    fn check_injection(&self) -> Result<(), String>;
    fn capture(&self, hook: Hook) -> Result<Box<dyn CaptureGuard>, String>;
    fn inject(&self, event: Injection) -> Result<(), String>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Edge {
    Left,
    #[default]
    Right,
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Alignment {
    #[default]
    Proportional,
    Start,
    End,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
    #[serde(default)]
    pub alignment: Alignment,
    pub target: Option<uuid::Uuid>,
    pub edge: Edge,
}

impl Screen {
    pub(crate) fn usable(&self) -> bool {
        self.size.usable()
            && self.origin.x.checked_add(self.size.width as i32).is_some()
            && self.origin.y.checked_add(self.size.height as i32).is_some()
    }
}

impl Size {
    pub(crate) fn usable(self) -> bool {
        (64..=32768).contains(&self.width) && (64..=32768).contains(&self.height)
    }
}
