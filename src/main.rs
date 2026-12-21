#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod desktop;
mod manager;
mod pi;
mod presentation;
mod settings;
mod widgets;

fn main() -> iced::Result {
    desktop::run()
}
