include!("../common_build.rs");

fn main() {
    // Keep ID 1 = Main (default executable icon), ID 2 = Editor, ID 3 = Viewer for legacy shortcuts.
    compile_exe_resources(
        "easilith_app",
        "Easilith",
        "Easilith",
        "Easilith",
        "Easilith",
        "easilith.exe",
        &[
            (AppIconKind::Main, "01_main", "1"),
            (AppIconKind::Editor, "02_editor", "2"),
            (AppIconKind::Viewer, "03_viewer", "3"),
        ],
    );
}
