// SPDX-License-Identifier: MPL-2.0
//! WEB-2: the one way a host starts the OS core. The desktop (`battalion-desktop`'s `Host::new`) and the server (`bos-server`)
//! both call [`boot`], so the core starts the same everywhere (the owner's UNIFY rule): the sign-in at start, the Armory, the
//! module slots and their bus, the keystore, the `net.` grants, the page capabilities and the OS capability server, the tools
//! folder, the shell's command table and its one event log. What differs per host is passed in [`Boot`]: the host's own
//! capabilities (the desktop's `ssh.*` and terminal windows), the module key its build carries, the hooks of its own surfaces, and
//! optionally its own prompters. Windows are not here: a host with windows starts them itself, around this.

use super::{CoreParts, ShellApi, ShellCore, ShellHooks};
use crate::caps::{Capability, CapsServer, CapsSettings, Dispatch, Events, KeystoreCap, SignedIn, UnlockPrompter};
use crate::keyvault::KeyVault;
use crate::modules::Slot;
use crate::net::{Grants, NetCap, NetSettings, OriginAsk, OriginPrompter};
use crate::schedule::{ScheduleCap, ScheduleSettings, Schedules, Waker};
use crate::{Paths, Supervisor};
use serde_json::json;
use std::sync::{Arc, OnceLock, Weak};

/// The capabilities only this host serves (the desktop's `ssh.*`, `terminal.*`), made once the event log exists. They join the
/// capability server's table (never a page's).
pub type ExtraCaps = Box<dyn FnOnce(&Paths, &KeyVault, &Arc<Events>) -> Vec<Arc<dyn Capability>> + Send>;

/// The prompters the core's capabilities call. Each one left `None` is the shared one: it tells the shell's clients through the
/// shell's event log ([`ShellApi::emit`]), which is what every host's clients read.
#[derive(Default)]
pub struct Prompts {
    pub keystore: Option<Arc<UnlockPrompter>>,
    pub origin: Option<Arc<OriginPrompter>>,
    pub waker: Option<Arc<Waker>>,
    pub signed_in: Option<Arc<SignedIn>>,
}

/// What a host hands [`boot`].
pub struct Boot {
    /// This build's version (the Armory judges `minOs` against it).
    pub os_version: String,
    /// The key a module must verify under (the OS update key). Empty: no module file loads (the built-in slots still serve).
    pub module_key: String,
    /// A key that may sign an app holding `armory.manage` (the OS update key), if this build has one.
    pub trust_os_key: Option<String>,
    /// Start the loopback capability server for app process parts. `false` on a host with no process parts (a phone): the pages'
    /// capabilities are served by a dispatch of their own.
    pub serve_caps: bool,
    pub extra_caps: Option<ExtraCaps>,
    pub prompts: Prompts,
    pub hooks: Box<dyn ShellHooks>,
}

/// A started core.
pub struct Booted {
    pub shell: Arc<ShellApi>,
    /// The capability server, when [`Boot::serve_caps`] asked for it and it started.
    pub caps: Option<CapsServer>,
}

/// Start the OS core on home `paths`. Order: the sign-in at start, the Armory, the slots, the capabilities, the shell.
pub fn boot(paths: Paths, b: Boot) -> Booted {
    // PHONE-SYNC-LIVE-1: every call to a paired PC names this build (X-Battalion-Client).
    crate::armory::pcsource::set_client_version(&b.os_version);
    let sup = Supervisor::new(paths.clone());
    let sups = crate::supervisor::Supervisors::new(sup.clone());
    let (who, login) = sign_in_at_start(&paths);
    let session = crate::Session::new(who);
    let armory = Arc::new(crate::armory::Armory::new(paths.clone(), sup.clone(), &b.os_version));
    // BOS-ARMORY-APP-1: the key BattalionOS's own updates are signed with is the only one that may sign an app holding
    // `armory.manage`.
    if let Some(k) = &b.trust_os_key {
        armory.trust_os_key(k);
    }
    let pc_repo = Arc::new(crate::armory::pcrepo::PcRepo::new(paths.clone()));
    // COLL-SYNC-4: the collections the installed apps declare, read fresh whenever the share server needs them.
    let reg = armory.clone();
    pc_repo.set_collections_source(Arc::new(move || reg.collections().unwrap_or_default()));
    // OS-MODULES-1: the OS notification store; every notice the PC queue takes is mirrored into it.
    let notices = crate::modules::notices_slot(&paths);
    pc_repo.mirror_notices_to(notices.clone());
    // MOD-OPENWITH-1 / MOD-SCHEDULE-1 / MOD-SYNC-1 / MOD-PCNOTICES-2: the swappable slots of this home.
    let openwith = crate::modules::openwith_slot(&paths);
    let schedule = crate::modules::schedule_slot(&paths);
    let sync = crate::modules::sync_slot(&paths);
    let pcnotices = crate::armory::pcnotices::slot(&paths);
    let slots = vec![notices, openwith.clone(), schedule, sync, pcnotices];
    // MOD-CATALOG-2: the `catalog.` slot with the means to fetch and swap modules from the feeds (`armory.moduleFeeds`, data).
    let (catalog, slots) = crate::armory::catalogmod::wire(&paths, &slots, &b.module_key);
    let vault = KeyVault::open(&paths);
    let net_grants = Arc::new(Grants::open(&paths));
    // The prompters reach the shell, which exists only after the capabilities: they hold it weakly through this cell.
    let cell: Arc<OnceLock<Weak<ShellApi>>> = Arc::new(OnceLock::new());
    let prompts = shared_prompts(b.prompts, &cell);
    let settings = CapsSettings::load(&paths);
    let events = Events::new(settings.max_events);
    let mut caps = page_caps(&paths, &slots, &vault, &net_grants, &prompts, &b.module_key);
    // OS-ASK-QUEUE-5: the OS queue; an app reaches it through `ask.*`, the person through the shell window.
    let asks = crate::asks::Asks::open(&paths, vault.clone());
    // `ask.*`: the OS names the asker from its manifest, never from the asker's words.
    {
        let p = paths.clone();
        caps.push(Arc::new(crate::asks::AskCap::new(
            asks.clone(),
            Box::new(move |id: &str| super::manifest::permissions_and_name(&p, id).map(|(_, n)| n).unwrap_or_else(|_| id.to_string())),
        )));
    }
    let (server, cap_dispatch) = if b.serve_caps {
        if let Some(extra) = b.extra_caps {
            caps.extend(extra(&paths, &vault, &events));
        }
        // SITE-3: process parts reach their person's paired computers (`peer.*`); a page does not (not in PAGE_PREFIXES).
        caps.push(Arc::new(crate::peercap::PeerCap::new(cell.clone())));
        match CapsServer::start(paths.clone(), Dispatch::new(caps, events.clone()), settings) {
            Ok(s) => {
                sup.set_os_url(Some(s.url().to_string()));
                let d = s.dispatch();
                bind_module_bus(&slots, &d);
                (Some(s), Some(d))
            }
            Err(e) => {
                crate::oslog::line(format!("capabilities: the OS capability server did not start ({e}); apps run without keystore.* and ssh.*"));
                (None, None)
            }
        }
    } else {
        // PHONE-PICKER-BUG-1 add-on: no process parts, so no server: the pages' capabilities behind a dispatch of their own.
        let d = Arc::new(Dispatch::new(caps, events.clone()));
        bind_module_bus(&slots, &d);
        (None, Some(d))
    };
    // MOD-CATALOG-2: the feeds are synced in the background, once at start and then on the auto-update timer.
    crate::armory::catalogmod::sync_in_background(catalog.clone(), "start");
    start_tools(&paths);
    // WEB-1: the shell's events are the OS's one event log (the dispatch's); a host whose dispatch did not start keeps its own.
    let events = cap_dispatch.as_ref().map(|d| d.events()).unwrap_or(events);
    let core = ShellCore::new(CoreParts { paths, sup, sups, session, login, auth: crate::auth::Providers::shipped(), armory, pc_repo, vault, cap_dispatch, net_grants, openwith, catalog });
    let _ = core.asks.set(asks.clone());
    let shell = ShellApi::new(core, events, b.hooks);
    let _ = cell.set(Arc::downgrade(&shell));
    let weak = Arc::downgrade(&shell);
    asks.set_notifier(Arc::new(move |user: &crate::UserId, kind: &str, data: serde_json::Value| {
        let Some(api) = weak.upgrade() else { return };
        if kind == crate::asks::EVENT_REQUEST {
            api.bring_to_front_for(user.as_str());
            api.emit_user(user.as_str(), super::events::ASK_REQUEST, data);
        } else {
            api.emit_user(user.as_str(), super::events::ASK_CLOSED, data);
        }
    }));
    // PAIR-2: dial the computers this one is paired with (the desktop and bos-server alike).
    shell.start_peer_links();
    Booted { shell, caps: server }
}

/// UR-4/UR-7: the principal and lock of a start. Login off: `login.defaultUser` by `auto`, unlocked. Login on: the session starts
/// locked until someone signs in. A damaged `etc/users.json` signs the owner in, says so in the OS log, and is never replaced.
fn sign_in_at_start(paths: &Paths) -> (crate::Principal, crate::auth::SessionLock) {
    let (who, lock, note) = crate::auth::start(paths);
    if let Some(n) = note {
        crate::oslog::line(format!("sign-in at start: {n}"));
    }
    super::access::set_shell_locked(lock.locked());
    (who, lock)
}

/// The prompters to use: the host's own where it gave one, else the shared ones (the shell's events).
fn shared_prompts(p: Prompts, cell: &Arc<OnceLock<Weak<ShellApi>>>) -> Prompts {
    let shell = {
        let cell = cell.clone();
        move || cell.get().and_then(Weak::upgrade)
    };
    let s = shell.clone();
    let keystore: Arc<UnlockPrompter> = p.keystore.unwrap_or_else(|| {
        Arc::new(move |uid: &str, id: &str, reason: Option<String>| {
            let Some(api) = s() else { return };
            let name = super::manifest::permissions_and_name(&api.core.paths, id).map(|(_, n)| n).unwrap_or_else(|_| id.to_string());
            api.bring_to_front_for(uid);
            api.emit_user(uid, super::events::KEYSTORE_REQUEST, json!({ "id": id, "name": name, "reason": reason }));
        })
    });
    let s = shell.clone();
    let origin: Arc<OriginPrompter> = p.origin.unwrap_or_else(|| Arc::new(move |ask: &OriginAsk, wait| s().is_some_and(|api| api.net_origin_prompt(ask, wait))));
    let s = shell.clone();
    let waker: Arc<Waker> = p.waker.unwrap_or_else(|| {
        Arc::new(move |uid: &str, id: &str, name: &str| {
            let Some(api) = s() else { return };
            api.events().publish_to_user(uid, id, "schedule", json!({ "name": name }));
            api.emit_user(uid, super::events::APP_WAKE, json!({ "id": id, "name": name }));
        })
    });
    let s = shell;
    let signed_in: Arc<SignedIn> = p.signed_in.unwrap_or_else(|| Arc::new(move || s().map(|api| api.core.principal().uid).unwrap_or_else(crate::UserId::owner)));
    Prompts { keystore: Some(keystore), origin: Some(origin), waker: Some(waker), signed_in: Some(signed_in) }
}

/// OS-GAP-NET-1: the capabilities an app's page reaches (`keystore.*`, `net.*`, `schedule.*`, `tools.*`) and the module caps, the
/// same on every device.
fn page_caps(paths: &Paths, slots: &[Arc<Slot>], vault: &KeyVault, grants: &Arc<Grants>, p: &Prompts, module_key: &str) -> Vec<Arc<dyn Capability>> {
    let schedules = Schedules::new(slots.iter().find(|s| s.prefix() == crate::modules::schedule::PREFIX).cloned().expect("the schedule slot is registered"), ScheduleSettings::load(paths));
    schedules.start(p.waker.clone().expect("shared_prompts fills every prompter"));
    let mut keystore = KeystoreCap::new(vault.clone(), p.keystore.clone());
    if let Some(s) = &p.signed_in {
        keystore = keystore.with_signed_in(s.clone());
    }
    let base: Vec<Arc<dyn Capability>> = vec![
        Arc::new(keystore),
        // OS-CAPS-2: `bodyFile` / `saveTo` stream from and to the app's own folder.
        Arc::new(NetCap::new(grants.clone(), NetSettings::load(paths), p.origin.clone()).with_files(paths.clone())),
        Arc::new(ScheduleCap::new(schedules)),
        Arc::new(crate::tools::ToolsCap::new(paths.clone())),
        // WEB-7: `telemetry.now` / `telemetry.range`, for the shell of a person who holds os.telemetry.read.
        Arc::new(crate::telemetry::cap::TelemetryCap::new(paths.clone())),
    ];
    base.into_iter().chain(module_caps(paths, slots, module_key)).collect()
}

/// OS-MODULES-1: the OS notification store (`notices.*`, a swappable module) and the OS's own control of the module host
/// (`modules.*`). A signature that does not verify under the module key never loads.
fn module_caps(paths: &Paths, slots: &[Arc<Slot>], key: &str) -> Vec<Arc<dyn Capability>> {
    use crate::modhost as boot;
    use crate::modules::SwapCap;
    let slots = slots.to_vec();
    // MOD-HOSTCALL-1: one bus for every slot, set before any module file loads, bound to the dispatch once it exists.
    let bus = crate::hostcall::HostBus::new(paths);
    for s in &slots {
        s.set_host(bus.clone());
    }
    if !key.is_empty() {
        // OS-MODULES-1 step 5: the signed modules this build carries are laid down under <home>/modules first, each only if it
        // verifies under the OS key; an installed version is left as it is.
        if let Some(b) = super::bundled_dir().map(|d| d.join("modules")).filter(|d| d.is_dir()) {
            for (label, r) in boot::lay_down_bundled_with(paths, key, &b, &bus) {
                crate::oslog::line(format!("modules: bundled {label}: {}", r.map(|(i, v)| format!("installed {i} {v}")).unwrap_or_else(|e| format!("not installed ({e})"))));
            }
        }
        for (id, v, r) in boot::boot(paths, &slots, key) {
            crate::oslog::line(format!("modules: {id} {v}: {}", r.map(|s| format!("serving {s}")).unwrap_or_else(|e| format!("not loaded ({e})"))));
        }
    }
    boot::watch(paths.clone(), slots.clone(), key.to_string(), crate::modules::ModuleSettings::load(paths).watch_ms);
    // MOD-HOSTCALL-1: the module-only host caps (an app's manifest cannot name `pclink` or `syncfs`, so no app reaches them).
    let mut caps: Vec<Arc<dyn Capability>> = vec![
        Arc::new(boot::ModulesCap::new(paths.clone(), slots.clone(), key.to_string()).with_bus(bus)),
        Arc::new(crate::hostcall::PclinkCap::new(paths.clone())),
        Arc::new(crate::hostcall::SyncfsCap::new(paths.clone())),
    ];
    caps.extend(slots.into_iter().map(|s| Arc::new(SwapCap(s)) as Arc<dyn Capability>));
    // test homes only: modules.* / notices.* callable from a file, no GUI (modules.probeMs, default off)
    boot::probe(paths.clone(), caps.clone(), crate::modules::ModuleSettings::load(paths).probe_ms);
    caps
}

/// MOD-HOSTCALL-1: the modules' host calls go to this dispatch from now on (before it, they answer `unavailable`).
fn bind_module_bus(slots: &[Arc<Slot>], d: &Arc<Dispatch>) {
    if let Some(bus) = slots.first().and_then(|s| s.host()) {
        bus.bind(d);
    }
}

/// OS-BIN-1: at start, in the background: the OS tools folder follows every app's current version, and the user PATH agrees with
/// `path.outsideTerminals`. A failure is logged; the OS starts either way.
fn start_tools(paths: &Paths) {
    let paths = paths.clone();
    let _ = std::thread::Builder::new().name("bos-tools".into()).spawn(move || {
        let _ = std::fs::create_dir_all(paths.bin());
        for (id, e) in crate::tools::sync_all(&paths, &crate::supervisor::platform_key()) {
            crate::oslog::line(format!("tools: {id}: {e}"));
        }
        if let Some(store) = crate::userpath::system() {
            if let Err(e) = crate::userpath::reconcile(&paths, store.as_ref()) {
                crate::oslog::line(format!("tools: the user PATH could not be checked: {e}"));
            }
        }
    });
}
