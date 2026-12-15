fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=../assets/app-icon.ico");
        println!("cargo:rerun-if-changed=src/dialog.rc");
        winresource::WindowsResource::new()
            .append_rc_content(include_str!("src/dialog.rc"))
            .set_icon("../assets/app-icon.ico")
            .compile()
            .expect("embed application icon");
    }
}
