#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Devices,
    Layout,
    Preferences,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Open(Page),
    Hide,
    Quit,
    #[cfg(target_os = "windows")]
    ToggleSharing,
    #[cfg(target_os = "macos")]
    TogglePanel,
}

#[derive(Debug, PartialEq, Eq)]
pub enum NativeAction {
    None,
    CreateWindow,
    Redraw,
    Exit,
    #[cfg(target_os = "windows")]
    ToggleSharing,
}

#[derive(Default)]
pub struct Lifecycle {
    pub visible: bool,
    pub window_created: bool,
    pub page: Page,
    pub quitting: bool,
}

impl Lifecycle {
    pub fn apply(&mut self, command: Command) -> NativeAction {
        if self.quitting {
            return NativeAction::None;
        }
        match command {
            Command::Open(page) => {
                let action = if self.window_created {
                    NativeAction::Redraw
                } else {
                    NativeAction::CreateWindow
                };
                self.page = page;
                self.window_created = true;
                self.visible = true;
                action
            }
            Command::Hide => {
                self.visible = false;
                if self.window_created {
                    NativeAction::Redraw
                } else {
                    NativeAction::None
                }
            }
            #[cfg(target_os = "macos")]
            Command::TogglePanel => self.apply(if self.visible {
                Command::Hide
            } else {
                Command::Open(self.page)
            }),
            #[cfg(target_os = "windows")]
            Command::ToggleSharing => NativeAction::ToggleSharing,
            Command::Quit => {
                self.visible = false;
                self.quitting = true;
                NativeAction::Exit
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_open_creates_window_once_and_hidden_reopen_forces_frame() {
        let mut state = Lifecycle::default();
        assert_eq!(state.apply(Command::Hide), NativeAction::None);
        assert!(!state.window_created);
        assert_eq!(
            state.apply(Command::Open(Page::Devices)),
            NativeAction::CreateWindow
        );
        state.apply(Command::Hide);
        assert_eq!(
            state.apply(Command::Open(Page::Layout)),
            NativeAction::Redraw
        );
    }

    #[test]
    fn quit_before_any_window_does_not_need_a_frame() {
        let mut state = Lifecycle::default();
        assert_eq!(state.apply(Command::Quit), NativeAction::Exit);
        assert!(!state.window_created);
    }

    #[test]
    fn startup_is_hidden_and_alive() {
        let state = Lifecycle::default();
        assert!(!state.visible);
        assert!(!state.window_created);
        assert!(!state.quitting);
    }

    #[test]
    fn menu_entries_select_pages_in_one_lifecycle() {
        let mut state = Lifecycle::default();
        for page in [Page::Devices, Page::Layout, Page::Preferences] {
            state.apply(Command::Open(page));
            assert!(state.visible);
            assert_eq!(state.page, page);
        }
    }

    #[test]
    fn twenty_close_reopen_cycles_preserve_background_and_page() {
        let mut state = Lifecycle::default();
        for _ in 0..20 {
            state.apply(Command::Open(Page::Preferences));
            assert!(state.visible);
            state.apply(Command::Hide);
            assert!(!state.visible);
            assert_eq!(state.page, Page::Preferences);
            assert!(state.window_created);
            assert!(!state.quitting);
        }
    }

    #[test]
    fn quit_is_terminal_even_when_commands_arrive_together() {
        let mut state = Lifecycle::default();
        state.apply(Command::Open(Page::Devices));
        state.apply(Command::Quit);
        state.apply(Command::Open(Page::Layout));
        state.apply(Command::Hide);
        assert!(state.quitting);
        assert!(!state.visible);
        assert_eq!(state.page, Page::Devices);
    }
}
