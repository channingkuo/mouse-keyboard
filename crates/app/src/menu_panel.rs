//! Attaches the settings surface to its AppKit status item.

use objc2::{rc::Retained, MainThreadMarker};
use objc2_app_kit::{NSEvent, NSStatusItem, NSView, NSWindow, NSWindowOrderingMode};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

pub const SIZE: [f32; 2] = [460.0, 560.0];

#[derive(Default)]
pub struct MenuPanel {
    item: Option<Retained<NSStatusItem>>,
    window: Option<Retained<NSWindow>>,
    focus_pending: bool,
}

impl MenuPanel {
    pub fn set_item(&mut self, item: Option<Retained<NSStatusItem>>) {
        self.item = item;
    }

    pub fn set_surface(&mut self, context: &eframe::CreationContext<'_>) {
        if let Ok(handle) = context.window_handle() {
            if let RawWindowHandle::AppKit(handle) = handle.as_raw() {
                // The borrowed window handle guarantees a live NSView on the UI thread.
                let view = unsafe { &*handle.ns_view.cast::<NSView>().as_ptr() };
                self.window = view.window();
            }
        }
        self.attach();
    }

    fn anchor(&self) -> Option<(Retained<NSWindow>, objc2_foundation::NSRect)> {
        let item = self.item.as_ref()?;
        let marker = MainThreadMarker::new()?;
        // The status item lives on the event loop's main thread.
        let button = item.button(marker)?;
        let parent = button.window()?;
        let bounds = parent.convertRectToScreen(button.convertRect_toView(button.bounds(), None));
        Some((parent, bounds))
    }

    pub fn pointer_on_item(&self) -> bool {
        self.anchor().is_some_and(|(_, rect)| {
            let point = NSEvent::mouseLocation();
            rect.origin.x <= point.x
                && point.x <= rect.origin.x + rect.size.width
                && rect.origin.y <= point.y
                && point.y <= rect.origin.y + rect.size.height
        })
    }

    pub fn attach(&mut self) {
        let (Some(window), Some((parent, item))) = (&self.window, self.anchor()) else {
            return;
        };
        let Some(screen) = parent.screen() else {
            return;
        };
        let visible = screen.visibleFrame();
        let mut frame = window.frame();
        let margin = 6.0;
        frame.size.width = frame.size.width.min(visible.size.width - 2.0 * margin);
        frame.size.height = frame.size.height.min(visible.size.height - 2.0 * margin);
        frame.origin.x = (item.origin.x + (item.size.width - frame.size.width) / 2.0)
            .max(visible.origin.x + margin)
            .min(visible.origin.x + visible.size.width - frame.size.width - margin);
        frame.origin.y = (item.origin.y - frame.size.height - 4.0).max(visible.origin.y + margin);
        window.setMovable(false);
        window.setHasShadow(true);
        window.setFrame_display(frame, false);
        if window.parentWindow().as_deref() != Some(&*parent) {
            // Both windows are retained for the call and owned by this main-thread application.
            unsafe { parent.addChildWindow_ordered(window, NSWindowOrderingMode::Above) };
        }
        self.focus_pending = true;
    }

    pub fn focus_if_pending(&mut self) {
        if let Some(window) = self
            .window
            .as_ref()
            .filter(|window| self.focus_pending && window.isVisible())
        {
            self.focus_pending = false;
            window.makeKeyAndOrderFront(None);
        }
    }

    pub fn hide(&mut self) {
        self.focus_pending = false;
        if let Some(window) = &self.window {
            window.orderOut(None);
            if let Some(parent) = window.parentWindow() {
                parent.removeChildWindow(window);
            }
        }
    }
}

impl Drop for MenuPanel {
    fn drop(&mut self) {
        self.hide();
    }
}
