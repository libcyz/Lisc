#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> iced::Result {
    let arg = std::env::args().nth(1);
    lisc::gui::run(arg)
}
