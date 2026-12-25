#![windows_subsystem = "windows"]

include!("../../common_loader.rs");

fn main() {
    loader::run_core_export("Просмотр изображений Easilith", b"easilith_run_viewer\0");
}
