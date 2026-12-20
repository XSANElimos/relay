#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod composer;
mod manager;
mod pi;
mod presentation;
mod surface;
mod workbench;

fn main() {
    workbench::run();
}
