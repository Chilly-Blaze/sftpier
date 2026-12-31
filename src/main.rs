#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod dialog;
mod drop_target;
mod editor;
mod file_io;
mod filename;
mod monitor;
mod remote;
mod storage;
mod terminal;
#[cfg(test)]
mod test_support;
mod transfer;
mod ui;
mod win;
mod worker;

fn main() {
    if let Err(error) = ui::run() {
        win::error(std::ptr::null_mut(), &error.to_string());
    }
}
