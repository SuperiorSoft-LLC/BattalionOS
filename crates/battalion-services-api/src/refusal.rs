// SPDX-License-Identifier: Apache-2.0
//! Refusal codes. Each code has one fixed sentence and one HTTP status (the `approvals::Refusal` pattern). Nothing
//! internal (paths, stack traces, secrets) ever goes back; the sentence is the whole answer.

use serde::{Deserialize, Serialize};

macro_rules! refusals {
    ($( $(#[$doc:meta])* $v:ident = $code:literal, $status:literal, $msg:literal; )*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum Refusal {
            $( $(#[$doc])* #[serde(rename = $code)] $v, )*
        }

        impl Refusal {
            /// Every refusal, in declaration order.
            pub const ALL: &'static [Refusal] = &[$(Refusal::$v),*];

            /// The wire code (`error.code`, the audit word).
            pub fn code(&self) -> &'static str {
                match self { $(Refusal::$v => $code,)* }
            }

            /// The one fixed sentence (`error.message`).
            pub fn message(&self) -> &'static str {
                match self { $(Refusal::$v => $msg,)* }
            }

            /// The HTTP status the headless form answers with.
            pub fn status(&self) -> u16 {
                match self { $(Refusal::$v => $status,)* }
            }

            pub fn from_code(code: &str) -> Option<Refusal> {
                match code { $($code => Some(Refusal::$v),)* _ => None }
            }
        }
    };
}

refusals! {
    // ---- signed command checks, in the order the manager runs them (section 4.3) ----
    /// 1. The device is not in the device set.
    UnknownDevice = "unknown-device", 403, "this device is not paired with this manager";
    /// 2. The device's role does not allow the op.
    NotAllowed = "not-allowed", 403, "this device's role does not allow that action";
    /// 3. The signature does not hold for the device's key.
    BadSignature = "bad-signature", 403, "the signature does not match this device's key; nothing was done";
    /// 4. The message names another manager.
    WrongManager = "wrong-manager", 403, "the command was signed for another server; nothing was done";
    /// 5. `|at - now|` is outside `services.applyWindowMs`.
    Expired = "expired", 403, "the command is too old or from the future (check the device's clock); sign it again";
    /// 6. The nonce is malformed or was seen.
    Replayed = "replayed", 403, "this command was already used; sign it again";
    /// 7. A fresh plan no longer hashes to `planSha256`.
    PlanChanged = "plan-changed", 409, "what would happen changed since you approved it; review the new plan and approve again";
    // ---- pairing, sessions, the device set ----
    AlreadyPaired = "already-paired", 409, "this manager is already paired; add new devices from a paired device";
    BadPairCode = "bad-pair-code", 403, "the pairing code is wrong or was already used; restart the manager with --new-pair-code for a new one";
    PairCodeExpired = "pair-code-expired", 403, "the pairing code has expired; restart the manager with --new-pair-code for a new one";
    NoSession = "no-session", 401, "sign in to this server again";
    LastAdmin = "last-admin", 409, "the last admin device cannot be removed or demoted";
    /// The device's vault is locked; the request waits for the person to unlock.
    Locked = "locked", 423, "unlock BattalionOS on this device to sign this action";
    /// The op needs a signature (or an admin signature) and none was given.
    SignatureRequired = "signature-required", 401, "this action needs a signed approval from a paired device";
    RateLimited = "rate-limited", 429, "too many requests; wait a moment and try again";
    // ---- the request itself ----
    BadRequest = "bad-request", 400, "the request is not well formed";
    UnknownOp = "unknown-op", 400, "the manager does not know that action";
    /// `health.rollback` and other internal ops are never accepted from outside.
    InternalOp = "internal-op", 403, "that action is the manager's own and cannot be requested";
    // ---- manifests and catalogs ----
    ManifestInvalid = "manifest-invalid", 422, "the service manifest is not valid";
    ManifestRefused = "manifest-refused", 422, "the service asks for host access that BattalionOS refuses (privileged, host namespaces, devices, the Docker socket, host paths or extra capabilities)";
    ManifestSignature = "manifest-signature", 422, "the service manifest is not signed by its catalog's publisher key";
    UnknownService = "unknown-service", 404, "no such service on this server";
    NotInCatalog = "not-in-catalog", 404, "no catalog source offers that service or version";
    // ---- planning ----
    PlatformUnsupported = "platform-unsupported", 422, "the service's image does not support this server's platform";
    DependencyCycle = "dependency-cycle", 422, "the service's dependencies form a cycle";
    NoProvider = "no-provider", 422, "no installed or catalog service satisfies a dependency";
    VersionOutOfRange = "version-out-of-range", 409, "the update is outside a dependent service's version range";
    HasDependents = "has-dependents", 409, "other services still depend on this one; remove them first";
    DoesNotFit = "does-not-fit", 409, "the server does not have enough free memory for this";
    NameConflict = "name-conflict", 409, "a container or volume with this name exists and is not managed by this server's manager";
    UnknownPlaceholder = "unknown-placeholder", 422, "the service uses a placeholder that has no value";
    AlreadyInstalled = "already-installed", 409, "the service is already installed";
    NotInstalled = "not-installed", 409, "the service is not installed";
    NoPrevious = "no-previous", 409, "there is no previous version to roll back to";
    NoSnapshot = "no-snapshot", 409, "rolling back needs a backup of the data, and none exists";
    /// CM-SEC4 M2: the release is older than the one installed and the signed plan does not say `downgrade: true`.
    Downgrade = "downgrade", 409, "this release is older than the one installed; approve it as a downgrade to go back";
    /// CM-SEC4 M3: the update removes or replaces the image signing key and the change was not acknowledged.
    ImageKeyChanged = "image-key-changed", 409, "this update removes or replaces the key its image is signed with; review the key change and approve it explicitly";
    /// CM-SEC4 M5: another service (or another route of this one) already serves that domain and path.
    RouteInUse = "route-in-use", 409, "another service already serves that domain and path";
    // ---- adoption (section 6) ----
    UnknownContainer = "unknown-container", 404, "no such container on this server";
    NotAdoptable = "not-adoptable", 409, "that container is managed by a BattalionOS manager or is already adopted";
    WatchOnly = "watch-only", 422, "that container can only be watched: it runs privileged, uses the Docker socket, host namespaces or devices, or its image has no registry digest";
    NotAdopted = "not-adopted", 409, "that service was installed, not adopted; remove it instead of releasing it";
    // ---- running ----
    DigestMismatch = "digest-mismatch", 502, "the image pulled does not match the pinned digest; nothing was installed";
    ImageSignature = "image-signature", 502, "the image is not signed by the publisher key in its manifest; nothing was installed";
    /// The service (or a dependency it installs) did not become healthy in time; the install was undone.
    Unhealthy = "unhealthy", 502, "the service did not become healthy in time; the install was undone";
    /// A provider's `provision` or `deprovision` step failed.
    ProvisionFailed = "provision-failed", 502, "a dependency could not be set up or cleaned up for this service; the change was undone or will be finished at the next start";
    /// The edge (Caddy) refused the regenerated routes: `caddy validate` or `caddy reload` failed, or the config it
    /// reports as loaded does not serve exactly the installed routes.
    EdgeReload = "edge-reload", 502, "the edge (Caddy) did not accept the new routes; the change was undone or will be finished at the next start";
    Suspended = "suspended", 409, "this server is suspended; services cannot start until it is resumed";
    Busy = "busy", 409, "another change is in progress on this server; try again when it finishes";
    RuntimeUnavailable = "runtime-unavailable", 503, "Docker is not reachable on this server";
    Internal = "internal", 500, "the manager hit an internal error; nothing more is shown here, see the manager's log";
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}
impl std::error::Error for Refusal {}
