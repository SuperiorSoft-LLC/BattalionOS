// SPDX-License-Identifier: MPL-2.0
//! UNIFY-1: the `os_win_*` rules moved to `battalion_host::shell::win_calls` (the shell table's window bodies run them on every
//! host); re-exported so the desktop reads them as before.

pub use battalion_host::shell::win_calls::*;
