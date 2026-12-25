include!("../common_build.rs");

fn main() {
    compile_exe_resources(
        "easilith_viewer",
        "Easilith.Viewer",
        "Easilith Image Viewer",
        "Просмотр изображений Easilith",
        "EasilithViewer",
        "easilith-viewer.exe",
        &[(AppIconKind::Viewer, "01_viewer", "1")],
    );
}
