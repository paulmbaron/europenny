//! MCP server over kontor's fact sheets and bank store.
//!
//! An AI session that acts as a person's secretary and advisor reads checked
//! facts and bank findings through this server instead of reading documents.
//! Every tool answers in compact plain text by default (a few hundred tokens)
//! and in JSON with `format: "json"`.
//!
//! The tool handlers are plain functions over a [`Ctx`]: the settings, the
//! date used as `as_of` and the timestamp used for acknowledgements. They
//! never read the clock and never touch the network; [`serve_stdio`] reads
//! the clock once per call and speaks MCP over stdin and stdout. The data
//! folder and the bank store are read again on every call, so a session
//! always sees the current state.
//!
//! Nothing but protocol messages is written to stdout.

mod card;
mod context;
mod error;
mod search;
mod server;
mod text;
mod tools;

pub use context::{Ctx, Settings};
pub use error::McpError;
pub use server::{KontorServer, serve_stdio};
pub use tools::{INSTRUCTIONS, ToolDef, ToolOutput, call_tool, tool_definitions};
