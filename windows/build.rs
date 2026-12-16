fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=../assets/app-icon.ico");
        winresource::WindowsResource::new()
            .set_icon("../assets/app-icon.ico")
            .set("CompanyName", env!("CARGO_PKG_AUTHORS"))
            .set("ProductName", "Mouse Keyboard")
            .set("FileDescription", "Mouse Keyboard")
            .set(
                "LegalCopyright",
                "Copyright (c) 2026 ChanningKuo and mykvm contributors",
            )
            .compile()
            .expect("embed application resources");
    }
}
