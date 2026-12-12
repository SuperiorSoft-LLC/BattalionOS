// SPDX-License-Identifier: MPL-2.0
// UR-7: the login page (window label `login`). It lists the people (`os_login_users`) and sends one person's password
// (`os_login_submit`); the host verifies it, unlocks and switches the session, and closes this window. The password is never
// kept here after the call, never logged and never shown.

import { hostOs, isDesktopHost, errText } from "./os";
import { createWebAuth } from "./webTransport";

export interface LoginUser {
  id: string;
  name: string;
  methods: string[];
}
export interface LoginState {
  enabled: boolean;
  locked: boolean;
  current: string;
  users: LoginUser[];
  /** Guest sign-in is on and a guest may be offered (the host answers `os_login_users`). */
  guestEnabled?: boolean;
  /** WEB-4: over HTTP the server lists no one (no enumeration): the person types who they are. */
  typedUser?: boolean;
  /** WEB-4: a first-run setup is waiting for its token (`/v1/setup`). */
  setup?: boolean;
}
export interface LoginApi {
  users(): Promise<LoginState>;
  submit(user: string, password: string): Promise<unknown>;
  /** `os_login_guest`: a guest signs in with no password (UR-FIX-1). */
  guest?(): Promise<unknown>;
  /** SETUP-1: the first-run setup: the token (from the setup link), the person's own user name and password. Signs them in. */
  setup?(token: string, user: string, password: string): Promise<unknown>;
  /** SETUP-1: the token the page's setup link carried (`?setup=`), if any. */
  setupToken?(): string | undefined;
  /** Called once a sign-in or setup worked (the browser goes on to the shell; the desktop window closes itself). */
  done?(): void;
}

/** The people who can sign in with a password, the session's person first (the one a lock screen expects). */
export function signInChoices(s: LoginState): LoginUser[] {
  const can = s.users.filter((u) => u.methods.includes("password"));
  return [...can.filter((u) => u.id === s.current), ...can.filter((u) => u.id !== s.current)];
}

/** Whether the page shows the Guest button: only while the host says guest sign-in is on. */
export const offersGuest = (s: LoginState): boolean => s.guestEnabled === true;

function el<K extends keyof HTMLElementTagNameMap>(doc: Document, tag: K, props: Record<string, string> = {}): HTMLElementTagNameMap[K] {
  return Object.assign(doc.createElement(tag), props);
}

/** Draw the page into `root` and wire it to `api`. */
export async function mountLogin(root: HTMLElement, api: LoginApi): Promise<void> {
  const doc = root.ownerDocument;
  const card = el(doc, "div", { className: "card" });
  root.replaceChildren(card);
  let state: LoginState;
  try {
    state = await api.users();
  } catch (e) {
    card.append(el(doc, "p", { className: "err", textContent: String(e) }));
    return;
  }
  if (state.setup && api.setup) {
    mountSetup(doc, card, api);
    return;
  }
  const choices = signInChoices(state);
  card.append(el(doc, "h1", { textContent: state.locked ? "Locked" : "Sign in" }));
  card.append(el(doc, "p", { className: "sub", textContent: state.locked ? "Sign in to unlock BattalionOS. Apps keep running." : "Choose who is signing in." }));
  const guestOk = offersGuest(state) && !!api.guest;
  const guestButton = () => {
    const b = el(doc, "button", { type: "button", id: "login-guest", textContent: "Continue as guest" });
    const e = el(doc, "p", { className: "err" });
    e.setAttribute("role", "alert");
    b.addEventListener("click", async () => {
      b.disabled = true;
      e.textContent = "";
      try {
        await api.guest!();
        api.done?.();
      } catch (x) {
        e.textContent = String(x);
      } finally {
        b.disabled = false;
      }
    });
    card.append(b, e);
  };
  if (choices.length === 0 && !state.typedUser && guestOk) {
    card.append(el(doc, "p", { className: "sub", textContent: "No one has a password yet." }));
    guestButton();
    return;
  }
  if (choices.length === 0 && !state.typedUser) {
    card.append(el(doc, "p", { className: "err", textContent: "No one has a password yet. Recovery: run `bos-app users reset-login owner` as this computer's account." }));
    return;
  }
  const form = el(doc, "form");
  const who: HTMLSelectElement | HTMLInputElement = state.typedUser
    ? el(doc, "input", { id: "login-user", type: "text", autocomplete: "username" })
    : el(doc, "select", { id: "login-user" });
  if (who instanceof HTMLSelectElement) for (const u of choices) who.append(el(doc, "option", { value: u.id, textContent: u.name || u.id }));
  const pw = el(doc, "input", { id: "login-password", type: "password", autocomplete: "current-password" });
  const go = el(doc, "button", { type: "submit", textContent: state.locked ? "Unlock" : "Sign in" });
  const err = el(doc, "p", { className: "err" });
  err.setAttribute("role", "alert");
  form.append(el(doc, "label", { htmlFor: "login-user", textContent: "Person" }), who, el(doc, "label", { htmlFor: "login-password", textContent: "Password" }), pw, go, err);
  card.append(form);
  if (guestOk) guestButton();
  pw.focus();
  form.addEventListener("submit", async (ev) => {
    ev.preventDefault();
    if (!pw.value || !who.value) return;
    go.disabled = true;
    err.textContent = "";
    const password = pw.value;
    pw.value = "";
    try {
      await api.submit(who.value, password);
      api.done?.();
    } catch (e) {
      err.textContent = String(e);
      pw.focus();
    } finally {
      go.disabled = false;
    }
  });
}

/** SETUP-1: the token a pasted setup link (or the bare token) holds. */
export function tokenFromLink(text: string): string {
  const t = text.trim();
  const m = /[?&]setup=([^&#\s]+)/.exec(t);
  return m ? decodeURIComponent(m[1]!) : t;
}

/**
 * SETUP-1: the first-run screen, "Create your account": the person's own user name, a password and its confirmation. The setup
 * token comes from the setup link (`?setup=`) and stays hidden; opened without it, the screen says where the link is and takes
 * the pasted link instead.
 */
function mountSetup(doc: Document, card: HTMLElement, api: LoginApi): void {
  const fromLink = api.setupToken?.() ?? "";
  card.append(el(doc, "h1", { textContent: "Create your account" }), el(doc, "p", { className: "sub", textContent: "Choose the user name and password you will sign in with." }));
  const form = el(doc, "form");
  const user = el(doc, "input", { id: "setup-user", type: "text", autocomplete: "username" });
  const pw = el(doc, "input", { id: "setup-password", type: "password", autocomplete: "new-password" });
  const pw2 = el(doc, "input", { id: "setup-confirm", type: "password", autocomplete: "new-password" });
  const go = el(doc, "button", { type: "submit", textContent: "Create account" });
  const err = el(doc, "p", { className: "err" });
  err.setAttribute("role", "alert");
  const link = el(doc, "input", { id: "setup-link", type: "text", autocomplete: "off" });
  if (!fromLink) {
    form.append(
      el(doc, "p", { className: "sub", id: "setup-where", textContent: "Open this page with the setup link the server printed when it started (in the server's log; with Docker: docker logs <container>), or paste that link here." }),
      el(doc, "label", { htmlFor: "setup-link", textContent: "Setup link" }),
      link,
    );
  }
  form.append(
    el(doc, "label", { htmlFor: "setup-user", textContent: "User name" }), user,
    el(doc, "label", { htmlFor: "setup-password", textContent: "Password" }), pw,
    el(doc, "label", { htmlFor: "setup-confirm", textContent: "Confirm password" }), pw2,
    go, err,
  );
  card.append(form);
  (fromLink ? user : link).focus();
  form.addEventListener("submit", async (ev) => {
    ev.preventDefault();
    err.textContent = "";
    const token = fromLink || tokenFromLink(link.value);
    const name = user.value.trim();
    if (!token) { err.textContent = "Paste the setup link from the server's log."; link.focus(); return; }
    if (!name) { err.textContent = "Choose a user name."; user.focus(); return; }
    if (!pw.value) { err.textContent = "Choose a password."; pw.focus(); return; }
    if (pw.value !== pw2.value) { err.textContent = "The two passwords do not match."; pw2.value = ""; pw2.focus(); return; }
    go.disabled = true;
    const password = pw.value;
    pw.value = "";
    pw2.value = "";
    try {
      await api.setup!(token, name, password);
      api.done?.();
    } catch (e) {
      err.textContent = errText(e);
      pw.focus();
    } finally {
      go.disabled = false;
    }
  });
}

/** The login page's api: Tauri's `os_login_*` commands in the desktop window, `/v1/*` over HTTP in a browser. */
export function loginApiFor(): LoginApi {
  if (isDesktopHost()) {
    return {
      users: () => hostOs.invoke("os_login_users") as Promise<LoginState>,
      submit: (user, password) => hostOs.invoke("os_login_submit", { user, password }),
      guest: () => hostOs.invoke("os_login_guest"),
    };
  }
  const auth = createWebAuth();
  const go = () => globalThis.location.assign("./");
  return {
    users: async () => {
      const s = await auth.session();
      if (s.signedIn && !s.locked) go();
      return { enabled: s.login !== false, locked: !!s.locked, current: s.user ?? "", users: [], typedUser: true, setup: !!s.setup };
    },
    submit: (user, password) => auth.login(user, password),
    // SETUP-1: the setup signs the person in; `done` goes straight on to the desktop.
    setup: (token, user, password) => auth.setup(token, user, password),
    setupToken: () => new URLSearchParams(globalThis.location.search).get("setup") ?? undefined,
    done: go,
  };
}

const root = typeof document !== "undefined" ? document.getElementById("root") : null;
if (root) void mountLogin(root, loginApiFor());
