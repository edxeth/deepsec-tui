//! deepsec-tui: a terminal interface for deepsec. Library part; the binary
//! in main.rs only parses arguments and dispatches.

pub mod advice;
pub mod app;
pub mod cli;
pub mod config;
pub mod deepsec;
pub mod gitfacts;
pub mod presets;
pub mod privfile;
pub mod run;
pub mod script;
pub mod startup;
pub mod trust;
pub mod tui;
pub mod ui;
pub mod workspace;
