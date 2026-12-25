//! End-to-end tests against a real mail server in Docker. See `tests/`.
//!
//! `cargo run -p opentelex-e2e --example seed` starts a server with some mail in
//! it, for trying the app by hand.

pub mod imap;
pub mod seed;
mod server;

pub use server::{PASSWORD, Server};
