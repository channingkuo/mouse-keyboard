use std::sync::{Arc, Mutex};

use crate::input::{
    Capture, CaptureGuard, Disposition, Hook, Injection, InputPlatform, Point, Screen, Size,
};

#[derive(Default)]
pub(crate) struct FakeInput {
    hook: Arc<Mutex<Option<Hook>>>,
    pub injected: Mutex<Vec<Injection>>,
    pub refuse_ups: Mutex<usize>,
}

impl FakeInput {
    pub fn capture_event(&self, event: Capture) -> Disposition {
        self.hook
            .lock()
            .unwrap()
            .clone()
            .map_or(Disposition::Pass, |hook| hook(event))
    }
}

struct Guard(Arc<Mutex<Option<Hook>>>);
impl CaptureGuard for Guard {}

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.lock().unwrap().take();
    }
}

impl InputPlatform for FakeInput {
    fn primary_screen(&self) -> Result<Screen, String> {
        Ok(Screen {
            id: "test".into(),
            origin: Point::default(),
            size: Size {
                width: 1200,
                height: 800,
            },
            scale_percent: 100,
        })
    }

    fn check_injection(&self) -> Result<(), String> {
        Ok(())
    }

    fn capture(&self, hook: Hook) -> Result<Box<dyn CaptureGuard>, String> {
        *self.hook.lock().unwrap() = Some(hook);
        Ok(Box::new(Guard(self.hook.clone())))
    }

    fn inject(&self, event: Injection) -> Result<(), String> {
        if matches!(
            event,
            Injection::Key { down: false, .. } | Injection::Button { down: false, .. }
        ) {
            let mut failures = self.refuse_ups.lock().unwrap();
            if let Some(remaining) = failures.checked_sub(1) {
                *failures = remaining;
                return Err("temporary native input unavailability".into());
            }
        }
        self.injected.lock().unwrap().push(event);
        Ok(())
    }
}
