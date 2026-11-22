//! Native event-loop smoke test. Uses the production host and renderer, with
//! commands injected at the tray/event-loop boundary, not physical menu clicks.
//! Run manually on an interactive Windows/macOS desktop.

#[path = "../src/lifecycle.rs"]
mod lifecycle;
#[cfg(target_os = "macos")]
#[path = "../src/menu_panel.rs"]
mod menu_panel;
#[path = "../src/tray.rs"]
mod tray;
#[path = "../src/ui.rs"]
mod ui;
#[path = "../src/window.rs"]
mod window;

#[allow(dead_code)]
mod desktop {
    include!("../src/desktop.rs");

    struct Smoke {
        host: Host,
        step: usize,
    }

    impl ApplicationHandler<eframe::UserEvent> for Smoke {
        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            self.host.resumed(event_loop);
        }

        fn user_event(&mut self, event_loop: &ActiveEventLoop, event: eframe::UserEvent) {
            if matches!(
                event,
                eframe::UserEvent::RequestRepaint {
                    cumulative_pass_nr: u64::MAX,
                    ..
                }
            ) {
                if self.step == 0 {
                    assert!(!self.host.gui_started());
                    assert!(self.host.context.lock().unwrap().is_none());
                    assert!(self.host.window_id.is_none());
                    eprintln!("PASS startup: tray running, no configuration window/context");
                } else if self.step <= 40 {
                    if self.step % 2 == 1 {
                        let page = match (self.step / 2) % 3 {
                            0 => crate::lifecycle::Page::Devices,
                            1 => crate::lifecycle::Page::Layout,
                            _ => crate::lifecycle::Page::Preferences,
                        };
                        self.host
                            .commands
                            .lock()
                            .unwrap()
                            .push(crate::lifecycle::Command::Open(page));
                        self.host.user_event(event_loop, event);
                        let state = self.host.state.lock().unwrap();
                        assert!(state.visible);
                        assert_eq!(state.page, page);
                        assert!(!state.quitting);
                    } else {
                        let id = self.host.window_id.expect("native window initialized");
                        self.host
                            .window_event(event_loop, id, WindowEvent::CloseRequested);
                        self.host
                            .window_event(event_loop, id, WindowEvent::RedrawRequested);
                        let state = self.host.state.lock().unwrap();
                        assert!(!state.visible);
                        assert!(state.window_created);
                        assert!(!state.quitting);
                        eprintln!("PASS close/reopen cycle {}", self.step / 2);
                    }
                } else {
                    self.host
                        .commands
                        .lock()
                        .unwrap()
                        .push(crate::lifecycle::Command::Quit);
                    self.host.user_event(event_loop, event);
                    assert!(self.host.state.lock().unwrap().quitting);
                    eprintln!("PASS quit: event loop exit requested");
                }
                self.step += 1;
            } else {
                self.host.user_event(event_loop, event);
            }
        }

        fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
            self.host.window_event(event_loop, id, event);
        }
        fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
            self.host.new_events(event_loop, cause);
        }
        fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
            self.host.about_to_wait(event_loop);
        }
        fn device_event(&mut self, event_loop: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
            self.host.device_event(event_loop, id, event);
        }
        fn exiting(&mut self, event_loop: &ActiveEventLoop) {
            self.host.exiting(event_loop);
        }
    }

    pub fn smoke() -> Result<(), Box<dyn std::error::Error>> {
        let mut builder = EventLoop::<eframe::UserEvent>::with_user_event();
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
            builder.with_activation_policy(ActivationPolicy::Accessory);
        }
        let event_loop = builder.build()?;
        event_loop.set_control_flow(ControlFlow::Wait);
        let host = create_host(&event_loop, false)?;
        let proxy = event_loop.create_proxy();
        std::thread::spawn(move || {
            for step in 0..42 {
                std::thread::sleep(std::time::Duration::from_millis(if step < 3 {
                    3000
                } else {
                    250
                }));
                if proxy
                    .send_event(eframe::UserEvent::RequestRepaint {
                        viewport_id: egui::ViewportId::ROOT,
                        when: std::time::Instant::now(),
                        cumulative_pass_nr: u64::MAX,
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let mut smoke = Smoke { host, step: 0 };
        event_loop.run_app(&mut smoke)?;
        assert_eq!(smoke.step, 42, "all native lifecycle steps completed");
        assert!(smoke.host.error.is_none());
        Ok(())
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    desktop::smoke()
}
