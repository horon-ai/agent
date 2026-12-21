//! A small Debug Adapter Protocol client.
//!
//! The `debug` tool drives one program at a time: it starts or attaches, sets
//! breakpoints, steps, and reads the stack, variables and output. This crate
//! speaks the protocol to the debugger the user has: `lldb-dap` or `gdb` for
//! native programs, debugpy for Python and Delve for Go. It installs nothing.

mod adapter;
mod session;

pub use adapter::{Adapter, Confine, Start};
pub use session::{Breakpoint, Frame, Place, Session, State, Stop, Variable};
