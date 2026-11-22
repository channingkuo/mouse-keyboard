use eframe::egui;

use crate::lifecycle::{Lifecycle, Page};

pub fn install_font(ctx: &egui::Context) -> bool {
    #[cfg(target_os = "macos")]
    let paths = [
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/STHeiti Light.ttc",
    ];
    #[cfg(target_os = "windows")]
    let paths = {
        let windows = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
        let fonts = std::path::PathBuf::from(windows).join("Fonts");
        [fonts.join("msyh.ttc"), fonts.join("simhei.ttf")]
    };
    for path in paths {
        if let Some(font) = std::fs::read(path).ok().and_then(validated_font) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert("system-cjk".into(), font.into());
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .push("system-cjk".into());
            ctx.set_fonts(fonts);
            return true;
        }
    }
    false
}

pub fn show(ctx: &egui::Context, state: &mut Lifecycle, chinese_font: bool) {
    egui::CentralPanel::default().show(ctx, |ui| {
        if !chinese_font {
            ui.heading("mouse-keyboard — M1 preview");
            ui.label("No Chinese system font could be loaded. Sharing is not implemented.");
            ui.label("Close this window to keep running in the tray. Use the tray menu to quit.");
            return;
        }
        ui.heading("mouse-keyboard");
        ui.label("M1 · 界面预览 · 共享尚未实现");
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label("角色：未选择");
            ui.label("连接：未启动");
            ui.label("权限：未检查");
        });
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            for (page, title) in [
                (Page::Devices, "设备与连接"),
                (Page::Layout, "屏幕排列"),
                (Page::Preferences, "偏好设置"),
            ] {
                ui.selectable_value(&mut state.page, page, title);
            }
        });
        ui.separator();
        ui.add_space(12.0);
        match state.page {
            Page::Devices => {
                ui.heading("设备与连接");
                ui.label("首次使用需先选择角色，再配对局域网内的设备。");
                ui.add_enabled_ui(false, |ui| {
                    let mut role = 0;
                    ui.radio_value(&mut role, 1, "Server：共享本机键鼠");
                    ui.radio_value(&mut role, 2, "Client：接收远端控制");
                    let _ = ui.button("添加设备");
                });
                ui.label("配置、身份与配对将在 M2 接入；本阶段不会建立连接。");
            }
            Page::Layout => {
                ui.heading("屏幕排列");
                ui.label("尚未读取显示器；本阶段不保存布局。");
                ui.add_enabled(false, egui::Button::new("保存排列"));
                ui.label("显示器识别、排列与边缘切换将在 M3 接入。");
            }
            Page::Preferences => {
                ui.heading("偏好设置");
                ui.add_enabled_ui(false, |ui| {
                    let mut disabled = false;
                    ui.checkbox(&mut disabled, "开机启动");
                    ui.checkbox(&mut disabled, "同步文本与图片剪贴板");
                    ui.label("暂停快捷键：尚未设置");
                });
                ui.label("偏好持久化与系统集成将在后续阶段接入。");
            }
        }
        ui.add_space(24.0);
        ui.separator();
        ui.label("关闭此窗口后继续后台运行；从托盘菜单重新打开或退出。");
    });
}

pub fn report_startup_error(message: &str) {
    eprintln!("{message}");
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
        let message: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
        let title: Vec<u16> = "mouse-keyboard".encode_utf16().chain(Some(0)).collect();
        // Both UTF-16 buffers are NUL-terminated and live for the synchronous dialog.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                message.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

fn validated_font(bytes: Vec<u8>) -> Option<egui::FontData> {
    ab_glyph::FontRef::try_from_slice_and_index(&bytes, 0).ok()?;
    Some(egui::FontData::from_owned(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_font_contents_are_rejected_before_egui_registration() {
        assert!(validated_font(Vec::new()).is_none());
        assert!(validated_font(b"truncated font".to_vec()).is_none());
    }
}
