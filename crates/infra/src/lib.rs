//! Infrastructure adapters for the application ports.

mod branch_parser;
mod diff_parser;
mod git_cli;
mod history_parser;
mod status_parser;

pub mod registry;

pub use git_cli::GitCliEngine;
