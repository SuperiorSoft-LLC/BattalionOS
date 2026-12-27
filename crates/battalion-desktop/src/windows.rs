// SPDX-License-Identifier: MPL-2.0
//! UNIFY-1: the window model moved to `battalion_host::shell::windows` (the transport-neutral shell, so a server keeps window state
//! by the same rules); re-exported so the desktop reads it as before.

pub use battalion_host::shell::windows::*;
