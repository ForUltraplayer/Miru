//! @file main.rs
//! @brief Miru 실행 진입점

// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    miru_lib::run()
}
