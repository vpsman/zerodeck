//! CodeDeck: an unofficial client for T3 Code servers, for small screens.
//!
//! [`auth`] pairs with a server, [`session`] keeps a live connection,
//! [`model`] turns the server's streams into a thread list and transcripts,
//! and [`commands`] builds the requests CodeDeck sends.

pub mod auth;
pub mod commands;
pub mod http;
pub mod model;
pub mod session;
pub mod ssh;
pub mod wire;

pub use auth::{Host, Store};
pub use session::{Event, Session};
