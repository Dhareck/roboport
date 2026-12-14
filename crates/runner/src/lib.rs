//! The runner owns sessions and PTYs. Clients (IDE, CLI) attach over a socket or an SSH pipe

pub mod conn;
pub mod daemon;
mod claude_hooks;
mod server;
mod state;

pub use state::Runner;

#[cfg(test)]
mod tests;
