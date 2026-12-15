// Sail su desktop: tutto il codice è nella libreria (src/lib.rs), condivisa con iOS.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    sail_lib::run()
}
