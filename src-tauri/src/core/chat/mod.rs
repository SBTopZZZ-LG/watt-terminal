//! The chat agent. Most modules do no I/O: how tool results are shaped for the model, how secrets are redacted,
//! the conversation history with its tool-call pairing, and the prompt. `agent_loop` runs a turn over them and
//! over the provider adapter (core/llm).

pub mod agent_loop;
pub mod attachments;
pub mod commands;
pub mod compaction;
pub mod context;
pub mod export;
pub mod history;
pub mod instructions;
pub mod project;
pub mod prompt;
pub mod questions;
pub mod redact;
pub mod side;
pub mod todo;
pub mod trim;
