//! Shared AI HTTP client, FreeDesktop Secret Service helper, and runtime `AI Smart Match`
//! classification engine for Filbert.
//!
//! Kept in its own crate so `filbert-core`, `filbert-daemon`, and `filbert-mcp` stay 100%
//! network-free, TLS-free, and keyring-free.

pub mod ai_client;
pub mod secrets;
pub mod smart_match;
