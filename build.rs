fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    // One look on every system, so that what was checked on one is what people get on the others.
    #[cfg(feature = "gui")]
    slint_build::compile_with_config("src/gui/app.slint", slint_build::CompilerConfiguration::new().with_style("fluent".into())).expect("src/gui/app.slint");
    // The icon that Explorer and the taskbar show. Without a resource compiler the programs still work.
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows")
        && let Err(e) = winresource::WindowsResource::new().set_icon("assets/icon.ico").compile()
    {
        println!("cargo:warning=the programs will have no icon: {e}");
    }
}
