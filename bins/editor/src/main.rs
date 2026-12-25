#![windows_subsystem = "windows"]

include!("../../common_loader.rs");

fn main() {
    loader::run_core_export("Редактор изображений Easilith", b"easilith_run_editor\0");
}
