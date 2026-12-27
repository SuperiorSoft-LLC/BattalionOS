// SPDX-License-Identifier: MPL-2.0
//! SERVER-KIT-1: signing in with the person's own SSH agent. The agent holds the keys and signs; no key file is opened and no key byte
//! comes here. Only for a login the person chose ("Add a server"): everything else uses the OS's own key ([`crate::SshSigner`]).

use crate::SshError;
use russh::keys::agent::client::{AgentClient, AgentStream};
use russh::keys::agent::AgentIdentity;
use russh::keys::Algorithm;

/// The agent Windows' own OpenSSH runs.
#[cfg(windows)]
const OPENSSH_PIPE: &str = r"\\.\pipe\openssh-ssh-agent";

type Client = AgentClient<Box<dyn AgentStream + Send + Unpin>>;

async fn connect(at: Option<&str>) -> Result<Client, SshError> {
    let at = at.map(str::to_string).or_else(|| std::env::var("SSH_AUTH_SOCK").ok().filter(|s| !s.is_empty()));
    let none = |e: russh::keys::Error| SshError::Agent(format!("no SSH agent answers on this computer ({e})"));
    #[cfg(windows)]
    {
        match AgentClient::connect_named_pipe(at.as_deref().unwrap_or(OPENSSH_PIPE)).await {
            Ok(c) => Ok(c.dynamic()),
            // PuTTY's agent, when no other was named.
            Err(e) if at.is_none() => AgentClient::connect_pageant().await.map(AgentClient::dynamic).map_err(|_| none(e)),
            Err(e) => Err(none(e)),
        }
    }
    #[cfg(unix)]
    {
        let Some(at) = at else { return Err(SshError::Agent("no SSH agent runs on this computer (SSH_AUTH_SOCK is not set)".into())) };
        AgentClient::connect_uds(at).await.map(AgentClient::dynamic).map_err(none)
    }
}

/// Offer the agent's keys one after the other; a server ends the login after a few, which its answer then says.
pub(crate) async fn login(handle: &mut russh::client::Handle<crate::client::Client>, user: &str, at: Option<&str>) -> Result<bool, SshError> {
    let mut agent = connect(at).await?;
    let keys = agent.request_identities().await.map_err(|e| SshError::Agent(e.to_string()))?;
    if keys.is_empty() {
        return Err(SshError::Agent("the SSH agent on this computer holds no key".into()));
    }
    for id in keys {
        let AgentIdentity::PublicKey { key, .. } = id else { continue };
        let hash = match key.algorithm() {
            Algorithm::Rsa { .. } => handle.best_supported_rsa_hash().await?.flatten(),
            _ => None,
        };
        match handle.authenticate_publickey_with(user, key, hash, &mut agent).await {
            Ok(r) if r.success() => return Ok(true),
            Ok(_) => {}
            // The person said no in the agent's window, or it needs a touch that did not come: the next key.
            Err(russh::AgentAuthError::Key(_)) => {}
            Err(e) => return Err(SshError::Ssh(e.to_string())),
        }
    }
    Ok(false)
}
