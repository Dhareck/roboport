//! The runner owns threads and PTYs. Clients (IDE, CLI) attach over a socket or an SSH pipe

mod agent;
mod archive;
mod claude_hooks;
pub mod conn;
pub mod daemon;
mod done;
mod pi_hooks;
mod review;
mod saved;
mod server;
mod state;

pub use state::Runner;

#[cfg(test)]
mod tests;
