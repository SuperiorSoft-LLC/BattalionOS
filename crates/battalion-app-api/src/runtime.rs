// SPDX-License-Identifier: MPL-2.0
//! What the OS and a running app say to each other: env names, ready file, health.

use serde::{Deserialize, Serialize};

/// Environment the OS gives a process. Names are part of contract v1.
pub mod env {
    pub const CONTRACT: &str = "BATTALION_CONTRACT";
    pub const APP_ID: &str = "BATTALION_APP_ID";
    pub const APP_VERSION: &str = "BATTALION_APP_VERSION";
    pub const APP_DIR: &str = "BATTALION_APP_DIR";
    pub const STATE_DIR: &str = "BATTALION_STATE_DIR";
    pub const READY_FILE: &str = "BATTALION_READY_FILE";
    pub const TOKEN_FILE: &str = "BATTALION_TOKEN_FILE";
    pub const UI_ORIGIN: &str = "BATTALION_UI_ORIGIN";
    /// SVC-APP-2: the OS capabilities url (`abi::Context::os_url`).
    pub const OS_URL: &str = "BATTALION_OS_URL";
    /// Tests and installs only: the OS home. Not given to apps.
    pub const HOME: &str = "BATTALION_HOME";
    /// OS-BIN-1: the BattalionOS Path (PATH syntax: `:` on Unix, `;` on Windows). Every process the OS starts gets it, and it is
    /// also in front of that process's `PATH`.
    pub const BOS_PATH: &str = "BOS_PATH";
    /// OS-ENV-1 (bos.terminal 1.1): the writable data folder of the app a process belongs to: its state folder (the same folder
    /// as `BATTALION_STATE_DIR` for its process part), created by the OS before the start. Every process the OS starts gets it: a
    /// process part, an install's init, a tool in a BattalionOS terminal (the folder of the app that placed the tool; a command no
    /// app placed gets `<home>/data/_tools/<name>`). Apps may not set it.
    pub const BOS_APP_DATA: &str = "BOS_APP_DATA";
    /// OS-ENV-1: set to `$BOS_APP_DATA/config` and `$BOS_APP_DATA/data` (both created), unless the process is already given its
    /// own value, so standard config libraries find a writable folder. On Windows `APPDATA` / `LOCALAPPDATA` are left alone.
    pub const XDG_CONFIG_HOME: &str = "XDG_CONFIG_HOME";
    pub const XDG_DATA_HOME: &str = "XDG_DATA_HOME";
}

/// `{contract, pid, url, health, stop, prepare?}` written by the process when it is ready.
/// `health`, `stop` and `prepare` are paths relative to `url`. `prepare` is optional: an app that names it is asked to get
/// ready before an update (see [PrepareRequest]); an app without it is only checked for `busy`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReadyFile {
    pub contract: u32,
    pub pid: u32,
    pub url: String,
    #[serde(default = "default_health")]
    pub health: String,
    #[serde(default = "default_stop")]
    pub stop: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepare: Option<String>,
}
fn default_health() -> String {
    "/health".into()
}
fn default_stop() -> String {
    "/stop".into()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadyError {
    NotJson(String),
    /// The process speaks another contract than the OS started it with.
    WrongContract { expected: u32, got: u32 },
    BadUrl(String),
    ZeroPid,
}
impl std::fmt::Display for ReadyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadyError::NotJson(e) => write!(f, "ready file is not valid: {e}"),
            ReadyError::WrongContract { expected, got } => write!(f, "ready file says contract {got}, expected {expected}"),
            ReadyError::BadUrl(u) => write!(f, "ready file url '{u}' is not a loopback http address"),
            ReadyError::ZeroPid => write!(f, "ready file pid is 0"),
        }
    }
}
impl std::error::Error for ReadyError {}

impl ReadyFile {
    /// The OS opens no port; an app only listens on loopback.
    pub fn parse(json: &str, expected_contract: u32) -> Result<ReadyFile, ReadyError> {
        let r: ReadyFile = serde_json::from_str(json).map_err(|e| ReadyError::NotJson(e.to_string()))?;
        if r.contract != expected_contract {
            return Err(ReadyError::WrongContract { expected: expected_contract, got: r.contract });
        }
        if r.pid == 0 {
            return Err(ReadyError::ZeroPid);
        }
        let loopback = ["http://127.0.0.1", "http://localhost", "http://[::1]"];
        let ok = loopback.iter().any(|p| {
            r.url.strip_prefix(p).is_some_and(|rest| rest.is_empty() || rest.starts_with(':') || rest.starts_with('/'))
        });
        if !ok {
            return Err(ReadyError::BadUrl(r.url));
        }
        Ok(r)
    }
}

/// Answer of `GET health`. `busy` = units of work in flight (the OS may ask before an update).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Health {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Body of `POST <prepare>` (bearer = the stop secret). Asked again until the answer is ready; every call is idempotent.
/// - `{to, now: false}`: get ready for the update to `to` (stop starting new work, let work in progress finish).
/// - `{to, now: true}`: checkpoint now and answer ready (work that is cut must be resumable after the restart).
/// - `{cancel: true}`: the update is not happening now; go back to normal work.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PrepareRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub now: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancel: bool,
}

/// Answer of `POST <prepare>`. `ready: false` carries how long the app expects to need (`etaMs`) and why, as a phrase that
/// completes "<App> will update when ...", e.g. "its agents finish their current step".
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct PrepareAnswer {
    pub ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eta_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}
