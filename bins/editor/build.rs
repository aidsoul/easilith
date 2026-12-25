include!("../common_build.rs");

fn main() {
    compile_exe_resources(
        "easilith_editor",
        "Easilith.Editor",
        "Easilith Image Editor",
        "Редактор изображений Easilith",
        "EasilithEditor",
        "easilith-editor.exe",
        &[(AppIconKind::Editor, "01_editor", "1")],
    );
}
