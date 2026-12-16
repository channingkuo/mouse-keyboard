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

impl Screen {
    /// Size in 96-DPI points, matching the coordinates macOS reports for its main display.
    /// Captured and injected coordinates stay in device pixels; only the menu label uses this.
    pub fn logical_size(&self) -> Size {
        let scale = u64::from(self.scale_percent.max(1));
        Size {
            width: ((u64::from(self.size.width) * 100) / scale) as u32,
            height: ((u64::from(self.size.height) * 100) / scale) as u32,
        }
    }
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
    pub(crate) fn center(self) -> Point {
        Point {
            x: self.width as i32 / 2,
            y: self.height as i32 / 2,
        }
    }

    pub(crate) fn usable(self) -> bool {
        (64..=32768).contains(&self.width) && (64..=32768).contains(&self.height)
    }
}

#[cfg(test)]
mod tests {
    use super::{Screen, Size};

    fn screen(width: u32, height: u32, scale_percent: u32) -> Screen {
        Screen {
            id: "windows-primary".into(),
            origin: Default::default(),
            size: Size { width, height },
            scale_percent,
        }
    }

    #[test]
    fn logical_size_keeps_100_percent_displays_unchanged() {
        assert_eq!(
            screen(1920, 1080, 100).logical_size(),
            Size {
                width: 1920,
                height: 1080
            }
        );
    }

    #[test]
    fn logical_size_divides_physical_pixels_by_the_system_scale() {
        assert_eq!(
            screen(1920, 1080, 150).logical_size(),
            Size {
                width: 1280,
                height: 720
            }
        );
        assert_eq!(
            screen(5120, 2880, 200).logical_size(),
            Size {
                width: 2560,
                height: 1440
            }
        );
    }

    #[test]
    fn logical_size_tolerates_reported_scales_below_96_dpi() {
        assert_eq!(
            screen(800, 600, 125).logical_size(),
            Size {
                width: 640,
                height: 480
            }
        );
        assert_eq!(
            screen(800, 600, 0).logical_size(),
            Size {
                width: 80_000,
                height: 60_000
            }
        );
    }
}
