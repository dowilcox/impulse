//! Coding agents in Impulse's terminals (the Swift `ImpulseKit/Agents`
//! folder): telling which agent a process is, what it's doing from what a
//! terminal sees and what its hooks report, setting up its hooks and
//! Impulse's MCP server in its own configuration, the tasks agents ask
//! for, and the messages they send each other.

pub mod cleared_replies;
pub mod counts;
pub mod event_log;
pub mod foundation_json;
pub mod hook_events;
pub mod hook_installer;
pub mod jsonc_edit;
pub mod known_agents;
pub mod mcp_installer;
pub mod state_machine;
pub mod subagents;
pub mod task_messages;
pub mod task_requests;
