use eframe::egui;

use crate::lifecycle::{Command, Lifecycle};

pub fn apply_commands(
    ctx: &egui::Context,
    state: &mut Lifecycle,
    commands: impl IntoIterator<Item = Command>,
    close_requested: bool,
) {
    let mut changed = close_requested;
    if close_requested {
        state.apply(Command::Hide);
    }
    for command in commands {
        state.apply(command);
        changed = true;
    }
    if state.quitting {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    } else if changed {
        if close_requested {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(state.visible));
        if state.visible {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lifecycle::Page;

    fn frame(
        state: &mut Lifecycle,
        commands: Vec<Command>,
        close: bool,
    ) -> Vec<egui::ViewportCommand> {
        let ctx = egui::Context::default();
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            apply_commands(ctx, state, commands.clone(), close);
        });
        output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .clone()
    }

    #[test]
    fn startup_frame_remains_hidden() {
        let commands = frame(&mut Lifecycle::default(), vec![Command::Hide], false);
        assert!(commands.contains(&egui::ViewportCommand::Visible(false)));
        assert!(!commands.contains(&egui::ViewportCommand::Focus));
    }

    #[test]
    fn open_restores_and_focuses_configuration() {
        let mut state = Lifecycle::default();
        let commands = frame(&mut state, vec![Command::Open(Page::Layout)], false);
        assert!(state.visible);
        assert_eq!(state.page, Page::Layout);
        assert!(commands.contains(&egui::ViewportCommand::Visible(true)));
        assert!(commands.contains(&egui::ViewportCommand::Minimized(false)));
        assert!(commands.contains(&egui::ViewportCommand::Focus));
    }

    #[test]
    fn native_close_hides_without_ending_event_loop() {
        let mut state = Lifecycle::default();
        state.apply(Command::Open(Page::Preferences));
        let commands = frame(&mut state, vec![], true);
        assert!(!state.visible);
        assert!(!state.quitting);
        assert!(commands.contains(&egui::ViewportCommand::CancelClose));
        assert!(commands.contains(&egui::ViewportCommand::Visible(false)));
        assert!(!commands.contains(&egui::ViewportCommand::Close));
    }

    #[test]
    fn quit_is_not_cancelled_by_a_simultaneous_native_close_or_open() {
        let mut state = Lifecycle::default();
        let commands = frame(
            &mut state,
            vec![Command::Quit, Command::Open(Page::Devices)],
            true,
        );
        assert!(state.quitting);
        assert!(commands.contains(&egui::ViewportCommand::Close));
        assert!(!commands.contains(&egui::ViewportCommand::CancelClose));
        assert!(!commands.contains(&egui::ViewportCommand::Visible(true)));
    }

    #[test]
    fn idle_frame_has_no_window_work_or_periodic_repaint() {
        let mut state = Lifecycle::default();
        let ctx = egui::Context::default();
        // Settle egui's initial font/viewport passes before measuring idle.
        for _ in 0..3 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                apply_commands(ctx, &mut state, [], false);
            });
        }
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            apply_commands(ctx, &mut state, [], false);
        });
        let viewport = &output.viewport_output[&egui::ViewportId::ROOT];
        assert!(viewport.commands.is_empty());
        assert_eq!(viewport.repaint_delay, std::time::Duration::MAX);
    }
}
