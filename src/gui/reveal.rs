//! Shows a folder in the file manager of the system.

use std::io;
use std::path::Path;
use std::process::Command;

pub fn reveal(dir: &Path) -> io::Result<()> {
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let windows = std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into());
        let mut c = Command::new(Path::new(&windows).join("explorer.exe"));
        // Explorer reads its command line in its own way, so the usual quoting does not fit.
        c.raw_arg(select(dir));
        c
    };
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut c = Command::new("/usr/bin/open");
        c.arg("-R").arg(dir);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = {
        let mut c = Command::new("xdg-open");
        c.arg(dir);
        c
    };
    let mut child = command.spawn()?;
    // Explorer reports failure even when it worked, so only the start counts.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(windows)]
fn select(dir: &Path) -> std::ffi::OsString {
    let mut arg = std::ffi::OsString::from("/select,\"");
    arg.push(dir);
    arg.push("\"");
    arg
}

#[cfg(all(test, windows))]
#[test]
fn odd_folder_names_are_quoted() {
    assert_eq!(select(Path::new(r"C:\a b, c\مشروع")), r#"/select,"C:\a b, c\مشروع""#);
}
