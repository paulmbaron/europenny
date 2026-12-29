//! MCP server over europenny's fact sheets and bank store.
//!
//! An AI session that acts as a person's secretary and advisor reads checked
//! facts and bank findings through this server instead of reading documents.
//! Every tool answers in compact plain text by default (a few hundred tokens)
//! and in JSON with `format: "json"`.
//!
//! The tool handlers are plain functions over a [`Ctx`]: the settings, the
//! date used as `as_of` (the local date), the timestamp used for
//! acknowledgements and a [`BankCache`]. They never read the clock and never
//! touch the network; [`serve_stdio`] reads the clock once per call and
//! speaks MCP over stdin and stdout. The fact sheets are read on every call.
//! The bank store is opened on every call; its bookings, their series and
//! findings are kept in the cache while the store file is unchanged (same
//! size, modification time, booking and import count), and an
//! acknowledgement clears the cache, so a session always sees the current
//! state.
//!
//! Nothing but protocol messages is written to stdout.

mod answer;
#[cfg(test)]
mod answer_tests;
mod bank_tools;
mod brief;
mod card;
#[cfg(test)]
mod card_cases;
mod context;
mod error;
mod files;
mod fresh;
#[cfg(test)]
mod fresh_tests;
mod handed;
#[cfg(test)]
mod handed_tests;
mod index;
#[cfg(test)]
mod index_reading_tests;
mod intake;
mod items;
mod on_disk;
mod payment_hint;
#[cfg(test)]
mod question_tests;
mod rank;
mod search;
mod server;
mod sessions;
#[cfg(test)]
mod settled_tests;
mod setup;
#[cfg(test)]
mod stranger_tests;
mod text;
mod tools;

pub use bank_tools::{
    in_inbox, migrate_entry, migration_of, render_accepted, render_booking, render_dry_run,
    render_probe, render_profile_check, render_running, render_statement_check,
    render_statement_dry_run, render_status, render_written, reserved_path_problem,
};
pub use brief::{
    BRIEF_CHARS, BRIEF_RULE, BriefFacts, Holdings, NOT_READ_IN_FULL, NOTHING_RECORDED,
    NOTHING_RECORDED_QUIET, STORED_BRIEF_BYTES, STORED_BRIEF_FILE, StoredBrief, WORK_RULE,
    brief_area_ok, brief_clean, brief_facts, brief_leftover_name, created_line, fit_list,
    offer_once, parse_stored_brief, read_stored_brief, render_brief, start_brief, store_brief,
    stored_brief_file, stored_brief_problem, stored_brief_text, unsafe_char,
};
pub use context::{
    BankCache, Ctx, DEFAULT_RUN_LIMIT, Facts, INDEX_RUN_LIMIT, IndexCache, ServerRun, Settings,
    ToolProfile,
};
pub use error::McpError;
pub use handed::{
    beside as handed_beside, described, settle_handed_over, waiting_text, with_message,
};
pub use server::{EuropennyServer, serve_stdio};
pub use setup::SETUP_GUIDE;
pub use tools::{
    INSTRUCTIONS, Offer, PROFILE_TABLE, ToolDef, ToolOutput, call_sheet_check, call_tool,
    listed_tool_definitions, offer, tool_definitions,
};
