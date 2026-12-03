//! Embeds the application icon and a version resource into
//! `stripsmith-gui.exe` when the target is Windows. Explorer, the taskbar
//! and the Start menu shortcut read the icon from this resource; the window
//! icon set at runtime only covers the title bar.
//!
//! MSVC targets compile the resource with `rc.exe` from the Windows SDK,
//! GNU targets with MinGW `windres` (`x86_64-w64-mingw32-windres` when cross
//! compiling).

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../assets/icon/stripsmith.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // windres runs in another directory, so the icon path is absolute; it is
    // built from components so that rc.exe sees only native separators.
    let icon = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("[build error]: Missing workspace root")
        .join("assets")
        .join("icon")
        .join("stripsmith.ico");
    let mut res = winresource::WindowsResource::new();
    res.set_icon(icon.to_str().expect("[build error]: Non-UTF-8 icon path"))
        .set("ProductName", "stripsmith")
        .set("FileDescription", "stripsmith label editor")
        .set("LegalCopyright", "GPL-2.0-or-later")
        .set("OriginalFilename", "stripsmith-gui.exe");
    // Attached to the binary only: the library's test executables need no
    // icon, and two resources with the same ID would not link.
    if let Err(e) = res.compile_for("stripsmith-gui") {
        panic!("[build error]: Cannot compile Windows resource: {e}");
    }
}
