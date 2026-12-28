//! Shared domain types and the versioned service protocol.

#![forbid(unsafe_code)]

pub mod config;
pub mod controller;
pub mod ipc;
pub mod lifecycle;
pub mod update;
pub mod windows;

#[cfg(test)]
mod tests;
