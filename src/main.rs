#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ui;
mod win;

fn main() {
    if let Err(error) = ui::run() {
        win::error(std::ptr::null_mut(), &error.to_string());
    }
}
