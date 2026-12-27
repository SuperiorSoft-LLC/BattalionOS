// SPDX-License-Identifier: MPL-2.0
//! KEYS-UI-1: a release job asks for a signature (docs/signing-keys.md), through the same inbox as a personal app:
//!
//! ```text
//! <home>/inbox/<rid>.json               {"schema":1,"op":"sign","folder":"<the file>","agent":"<who>","args":{"name","version","key"?}}
//! <home>/inbox/<rid>.result.json        waiting -> done {result: {signature, publicKey}} | declined | refused | failed
//! <home>/inbox/staged/<rid>/sign.json   what the page shows
//! ```
//!
//! The OS measures the file's size and checksum itself; the name and version are what the job says. Only the person's Allow, with
//! their keystore passphrase, signs (`os_signing_answer`).

use super::*;

pub const SIGN_OP: &str = "sign";
const RECORD: &str = "sign.json";

/// What the page shows of one request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignOffer {
    pub rid: String,
    /// The job's words.
    pub name: String,
    pub version: String,
    pub agent: String,
    /// The name of the key the job hopes for (the person picks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// What the OS measured.
    pub file: String,
    pub size: u64,
    pub sha256: String,
}

/// One of the job's words: 1 to 80 characters, no control characters.
fn word(s: Option<&str>, what: &str) -> Result<String> {
    s.map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().count() <= 80 && !s.chars().any(char::is_control))
        .map(str::to_string)
        .ok_or_else(|| ArmoryError::WrongState(format!("a sign request needs {what} (1 to 80 characters)")))
}

impl Armory {
    /// Stage a `sign` request for the person and write its `waiting` answer.
    pub(super) fn sign_offer(&self, req: &InboxRequest) -> Result<SignOffer> {
        let arg = |k: &str| req.args.as_ref().and_then(|a| a.get(k)).and_then(|v| v.as_str());
        let (name, version, agent) = (word(arg("name"), "a name")?, word(arg("version"), "a version")?, word(req.agent.as_deref(), "who asks (agent)")?);
        let key = arg("key").map(|k| word(Some(k), "a key name")).transpose()?;
        let file = PathBuf::from(req.folder.as_deref().unwrap_or(""));
        if !file.is_absolute() || !file.is_file() {
            return Err(ArmoryError::WrongState("a sign request names the full path of one file".into()));
        }
        let (sha256, size) = crate::signing::checksum(&file)?;
        let o = SignOffer { rid: req.rid.clone(), name, version, agent, key, file: file.display().to_string(), size, sha256 };
        let dir = self.staged_dir(&req.rid);
        std::fs::create_dir_all(&dir)?;
        store::write_json(&dir.join(RECORD), &o)?;
        self.sign_finish(&o.rid, "waiting", "waiting for the owner to allow the signature in BattalionOS Settings".into(), None)?;
        Ok(o)
    }

    /// The requests waiting for the person, oldest first.
    pub fn sign_pending(&self) -> Vec<SignOffer> {
        let mut v: Vec<SignOffer> = std::fs::read_dir(self.inbox_dir().join("staged"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| store::read_json::<SignOffer>(&e.path().join(RECORD)).ok().flatten())
            .filter(|o| self.inbox_result(&o.rid).is_some_and(|r| r.state == "waiting"))
            .collect();
        v.sort_by(|a, b| a.rid.cmp(&b.rid));
        v
    }

    /// Answer request `rid`; `result` carries a signature and a public key, never a secret.
    pub fn sign_finish(&self, rid: &str, state: &str, message: String, result: Option<serde_json::Value>) -> Result<()> {
        self.inbox_finish(&InboxResult { schema: 1, rid: rid.into(), state: state.into(), id: None, version: None, from: None, message, result })
    }
}
