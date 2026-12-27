// SPDX-License-Identifier: MPL-2.0
//! Host base of BattalionOS (MPL-2.0): where things live, how they are written safely, who may
//! write them, what was in flight when the OS died, and the one state machine per app.
//! Knows no app by name.

pub mod appenv;
pub mod appfiles;
pub mod applog;
pub mod appstore;
pub mod asks;
pub mod armory;
pub mod auth;
pub mod boot;
pub mod caps;
pub mod collections;
pub mod collsync;
pub mod dev;
pub mod diskspace;
pub mod firstrun;
pub mod fs;
pub mod fsprivate;
pub mod hostcall;
pub mod job;
pub mod journal;
pub mod keyvault;
pub mod lock;
pub mod modhost;
pub mod modules;
pub mod net;
pub mod openwith;
pub mod oslog;
pub mod osupdate;
pub mod pagefiles;
pub mod pairing;
pub mod paths;
pub mod peercap;
pub mod peersetup;
pub mod peerupdate;
pub mod peerlink;
pub mod peeropenings;
pub mod peertunnel;
pub mod peers;
pub mod signing;
pub mod principal;
pub mod process;
pub mod roots;
pub mod schedule;
pub mod serverkit;
pub mod shell;
pub mod sdk;
pub mod sockwait;
pub mod xfer;
pub mod state;
pub mod store;
#[cfg(not(bos_mobile))]
pub mod terminal;
pub mod tls;
pub mod tools;
pub mod userpath;
pub mod userreg;
pub mod usermigrate;
pub mod usermgmt;
pub mod supervisor;
pub mod telemetry;
pub mod uiport;
pub mod win32;
pub mod worker;
#[cfg(test)]
pub(crate) mod test_dir;

pub use journal::{Journal, JournalEntry, Pending};
pub use lock::{Lock, LockError};
pub use paths::{Paths, SystemPaths, UserId, UserPaths};
pub use principal::{Principal, Session, Transport};
pub use state::{AppState, Current};
pub use supervisor::{AppStatus, Settings as SupervisorSettings, SupError, Supervisor};
