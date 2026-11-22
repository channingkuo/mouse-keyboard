use crate::{tray, ui, window};
use std::sync::{Arc, Mutex};

use crate::lifecycle::{Command, Lifecycle, NativeAction};
use crate::tray::{Commands, Tray};
use eframe::egui;
use winit::{
    application::ApplicationHandler,
    event::{DeviceEvent, DeviceId, StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    window::WindowId,
};

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut builder = EventLoop::<eframe::UserEvent>::with_user_event();
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        builder
            .with_activation_policy(ActivationPolicy::Accessory)
            .with_activate_ignoring_other_apps(false);
    }
    let event_loop = builder.build()?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut host = create_host(&event_loop, true)?;
    event_loop.run_app(&mut host)?;
    if let Some(error) = host.error {
        return Err(error.into());
    }
    Ok(())
}

fn create_host(
    event_loop: &EventLoop<eframe::UserEvent>,
    start_runtime: bool,
) -> std::io::Result<Host> {
    let state = Arc::new(Mutex::new(Lifecycle::default()));
    let context = Arc::new(Mutex::new(None::<egui::Context>));
    let runtime = if start_runtime {
        let state = state.clone();
        let context = context.clone();
        #[cfg(target_os = "windows")]
        let runtime_proxy = event_loop.create_proxy();
        Some(Arc::new(mouse_keyboard_core::Runtime::start_with_input(
            Arc::new(mouse_keyboard_platform::NativeInput::new()),
            move || {
                // Refresh native tray labels even before a settings window exists.
                #[cfg(target_os = "windows")]
                let _ = runtime_proxy.send_event(eframe::UserEvent::RequestRepaint {
                    viewport_id: egui::ViewportId::ROOT,
                    when: std::time::Instant::now(),
                    cumulative_pass_nr: 0,
                });
                if state.lock().unwrap().visible {
                    if let Some(ctx) = context.lock().unwrap().as_ref() {
                        ctx.request_repaint();
                    }
                }
            },
        )?))
    } else {
        None
    };
    let commands = Arc::new(Mutex::new(Vec::new()));
    let ui_commands = commands.clone();
    let ui_proxy = event_loop.create_proxy();
    #[cfg(target_os = "macos")]
    let panel = std::rc::Rc::new(std::cell::RefCell::new(
        crate::menu_panel::MenuPanel::default(),
    ));
    #[cfg(target_os = "macos")]
    let ui_panel = panel.clone();
    let viewport = egui::ViewportBuilder::default()
        .with_title("mouse-keyboard")
        .with_icon(
            eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/app-icon.png"))
                .expect("valid embedded icon"),
        );
    #[cfg(target_os = "macos")]
    let viewport = viewport
        .with_inner_size(crate::menu_panel::SIZE)
        .with_resizable(false)
        .with_decorations(false)
        .with_taskbar(false);
    #[cfg(not(target_os = "macos"))]
    let viewport = viewport
        .with_inner_size([820.0, 580.0])
        .with_min_inner_size([690.0, 460.0]);
    let ui_runtime = runtime.clone();
    let ui_state = state.clone();
    let ui_context = context.clone();
    // create_native only builds a handler. Delaying resumed keeps native windows,
    // fonts and the renderer uninitialized until the first configuration request.
    let gui = eframe::create_native(
        "mouse-keyboard",
        eframe::NativeOptions {
            viewport,
            renderer: eframe::Renderer::Glow,
            persist_window: false,
            ..Default::default()
        },
        Box::new(move |cc| {
            #[cfg(target_os = "macos")]
            ui_panel.borrow_mut().set_surface(cc);
            let view = ui::Settings::new(&cc.egui_ctx, ui_runtime);
            *ui_context.lock().unwrap() = Some(cc.egui_ctx.clone());
            Ok(Box::new(Configuration {
                state: ui_state,
                view,
                commands: ui_commands,
                proxy: ui_proxy,
            }))
        }),
        event_loop,
    );
    Ok(Host {
        gui,
        runtime,
        state,
        context,
        commands,
        #[cfg(target_os = "macos")]
        panel,
        #[cfg(target_os = "macos")]
        panel_focused: false,
        proxy: event_loop.create_proxy(),
        tray: None,
        window_id: None,
        error: None,
    })
}

struct Host {
    gui: eframe::EframeWinitApplication<'static>,
    runtime: Option<Arc<mouse_keyboard_core::Runtime>>,
    state: Arc<Mutex<Lifecycle>>,
    context: Arc<Mutex<Option<egui::Context>>>,
    commands: Commands,
    #[cfg(target_os = "macos")]
    panel: std::rc::Rc<std::cell::RefCell<crate::menu_panel::MenuPanel>>,
    #[cfg(target_os = "macos")]
    panel_focused: bool,
    proxy: winit::event_loop::EventLoopProxy<eframe::UserEvent>,
    tray: Option<Tray>,
    window_id: Option<WindowId>,
    error: Option<String>,
}

impl Host {
    fn gui_started(&self) -> bool {
        self.state.lock().unwrap().window_created
    }
}

impl ApplicationHandler<eframe::UserEvent> for Host {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.tray.is_none() {
            match Tray::new(self.proxy.clone(), self.commands.clone()) {
                Ok(tray) => {
                    #[cfg(target_os = "macos")]
                    self.panel.borrow_mut().set_item(tray.status_item());
                    #[cfg(target_os = "windows")]
                    let mut tray = tray;
                    #[cfg(target_os = "windows")]
                    if let Some(runtime) = &self.runtime {
                        tray.set_language(runtime.snapshot().language);
                    }
                    self.tray = Some(tray);
                }
                Err(error) => {
                    let message = format!("Failed to create mouse-keyboard tray: {error}");
                    ui::report_startup_error(&message);
                    self.error = Some(message);
                    event_loop.exit();
                    return;
                }
            }
        }
        if self.gui_started() {
            self.gui.resumed(event_loop);
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: eframe::UserEvent) {
        #[cfg(target_os = "windows")]
        if let (Some(tray), Some(runtime)) = (&mut self.tray, &self.runtime) {
            tray.set_language(runtime.snapshot().language);
        }
        let commands = std::mem::take(&mut *self.commands.lock().unwrap());
        for command in commands {
            #[cfg(target_os = "macos")]
            let command = if command == Command::TogglePanel {
                let state = self.state.lock().unwrap();
                if state.visible {
                    Command::Hide
                } else {
                    Command::Open(state.page)
                }
            } else {
                command
            };
            let action = self.state.lock().unwrap().apply(command);
            match action {
                NativeAction::Exit => {
                    event_loop.exit();
                    return;
                }
                NativeAction::CreateWindow => self.gui.resumed(event_loop),
                NativeAction::Redraw => {
                    #[cfg(target_os = "macos")]
                    if command == Command::Hide {
                        self.panel_focused = false;
                        self.panel.borrow_mut().hide();
                    } else {
                        self.panel.borrow_mut().attach();
                    }
                    if let Some(ctx) = self.context.lock().unwrap().as_ref() {
                        window::apply_commands(
                            ctx,
                            &mut self.state.lock().unwrap(),
                            [command],
                            false,
                        );
                    }
                    // Hidden Windows windows cannot be relied on to receive WM_PAINT.
                    // Dispatch directly on the event-loop thread instead.
                    if let Some(id) = self.window_id {
                        self.gui
                            .window_event(event_loop, id, WindowEvent::RedrawRequested);
                    }
                }
                #[cfg(target_os = "windows")]
                NativeAction::ToggleSharing => {
                    if let Some(runtime) = &self.runtime {
                        let _ = runtime.send(mouse_keyboard_core::Command::ToggleSharing);
                    }
                }
                NativeAction::None => {}
            }
        }
        if self.gui_started() {
            self.gui.user_event(event_loop, event);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        self.window_id = Some(id);
        #[cfg(target_os = "macos")]
        let paint = matches!(event, WindowEvent::RedrawRequested);
        #[cfg(target_os = "macos")]
        if let WindowEvent::Focused(focused) = event {
            let lost_focus = std::mem::replace(&mut self.panel_focused, focused) && !focused;
            if lost_focus
                && !self.panel.borrow().pointer_on_item()
                && self.state.lock().unwrap().visible
            {
                tray::queue(&self.commands, &self.proxy, Command::Hide);
            }
        }
        if let Some(runtime) = &self.runtime {
            match event {
                WindowEvent::Focused(focused) => runtime.set_configuration_focused(focused),
                WindowEvent::CloseRequested | WindowEvent::Destroyed => {
                    runtime.set_configuration_focused(false)
                }
                _ => {}
            }
        }
        self.gui.window_event(event_loop, id, event);
        #[cfg(target_os = "macos")]
        if paint {
            self.panel.borrow_mut().focus_if_pending();
        }
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        if self.gui_started() {
            self.gui.new_events(event_loop, cause);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.gui_started() {
            self.gui.about_to_wait(event_loop);
        }
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        if self.gui_started() {
            self.gui.device_event(event_loop, id, event);
        }
    }

    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        if self.gui_started() {
            self.gui.suspended(event_loop);
        }
    }

    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        #[cfg(target_os = "macos")]
        self.panel.borrow_mut().hide();
        if self.gui_started() {
            self.gui.exiting(event_loop);
        }
        self.runtime.take();
    }
}

struct Configuration {
    state: Arc<Mutex<Lifecycle>>,
    view: ui::Settings,
    commands: Commands,
    proxy: winit::event_loop::EventLoopProxy<eframe::UserEvent>,
}

impl eframe::App for Configuration {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let mut state = self.state.lock().unwrap();
        let close_requested = ctx.input(|input| input.viewport().close_requested());
        window::apply_commands(ctx, &mut state, [], close_requested);
        #[cfg(target_os = "macos")]
        if state.visible && ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            tray::queue(&self.commands, &self.proxy, Command::Hide);
        }
        if state.visible && self.view.show(ctx, &mut state.page) {
            tray::queue(&self.commands, &self.proxy, Command::Quit);
        }
    }
}
