#![windows_subsystem = "windows"]

include!("../../common_loader.rs");

fn main() {
    loader::run_core_export("Easilith", b"easilith_run_app\0");
}
