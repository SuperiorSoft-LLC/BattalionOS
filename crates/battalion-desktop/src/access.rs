// SPDX-License-Identifier: MPL-2.0
//! Who may act on whom. WEB-1: the rules moved to `battalion_host::shell::access`, so the transport-neutral shell table
//! (`battalion_host::shell::ShellApi`) and the Tauri commands run the same checks; this module keeps the old path for the
//! desktop's code.

pub use battalion_host::shell::access::*;
