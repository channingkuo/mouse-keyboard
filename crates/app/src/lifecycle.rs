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
}

#[derive(Default)]
pub struct Lifecycle {
    pub visible: bool,
    pub page: Page,
    pub quitting: bool,
}

impl Lifecycle {
    pub fn apply(&mut self, command: Command) {
        if self.quitting {
            return;
        }
        match command {
            Command::Open(page) => {
                self.page = page;
                self.visible = true;
            }
            Command::Hide => self.visible = false,
            Command::Quit => {
                self.visible = false;
                self.quitting = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_is_hidden_and_alive() {
        let state = Lifecycle::default();
        assert!(!state.visible);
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
