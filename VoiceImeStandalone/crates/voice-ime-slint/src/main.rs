// Windows 发布构建隐藏控制台黑框
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    voice_ime_slint_lib::run();
}
