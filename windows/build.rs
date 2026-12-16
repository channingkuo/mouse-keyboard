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
                concat!("Copyright (c) 2026 ", env!("CARGO_PKG_AUTHORS")),
            )
            .compile()
            .expect("embed application resources");
    }
}
