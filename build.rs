//! On Windows, the logo is the executables' icon: Explorer and the taskbar
//! show it, and GPUI gives its windows icon resource 1, which `set_icon`
//! fills. Other platforms take the icon from their package (`packaging/`).

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // The text `rust_i18n::i18n!` reads while compiling, which the macro
    // does not tell Cargo about.
    println!("cargo:rerun-if-changed=locales");
    println!("cargo:rerun-if-changed=assets/logo/shellas.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // Match macOS / Linux's 8 MiB main-thread stack on Windows (MSVC
        // defaults to 1 MiB, which overflows in deep GPUI render trees).
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            println!("cargo:rustc-link-arg-bins=/STACK:8388608");
        }
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon("assets/logo/shellas.ico")
            .set("ProductName", "ShellAs")
            .set("FileDescription", "ShellAs")
            // Bastion launchers identify Xshell and WinSCP through this resource.
            .set("OriginalFilename", "shellas.exe");
        if let Err(error) = resource.compile() {
            panic!("cannot embed the icon: {error}");
        }
    }
}
