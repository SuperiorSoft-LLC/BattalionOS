// SPDX-License-Identifier: MPL-2.0
// UR-7: the login page (window label `login`). It lists the people (`os_login_users`) and sends one person's password
// (`os_login_submit`); the host verifies it, unlocks and switches the session, and closes this window. The password is never
// kept here after the call, never logged and never shown.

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
}
export interface LoginApi {
  users(): Promise<LoginState>;
  submit(user: string, password: string): Promise<unknown>;
  /** `os_login_guest`: a guest signs in with no password (UR-FIX-1). */
  guest?(): Promise<unknown>;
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
      } catch (x) {
        e.textContent = String(x);
      } finally {
        b.disabled = false;
      }
    });
    card.append(b, e);
  };
  if (choices.length === 0 && guestOk) {
    card.append(el(doc, "p", { className: "sub", textContent: "No one has a password yet." }));
    guestButton();
    return;
  }
  if (choices.length === 0) {
    card.append(el(doc, "p", { className: "err", textContent: "No one has a password yet. Recovery: run `bos-app users reset-login owner` as this computer's account." }));
    return;
  }
  const form = el(doc, "form");
  const who = el(doc, "select", { id: "login-user" });
  for (const u of choices) who.append(el(doc, "option", { value: u.id, textContent: u.name || u.id }));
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
    if (!pw.value) return;
    go.disabled = true;
    err.textContent = "";
    const password = pw.value;
    pw.value = "";
    try {
      await api.submit(who.value, password);
    } catch (e) {
      err.textContent = String(e);
      pw.focus();
    } finally {
      go.disabled = false;
    }
  });
}

interface Tauri {
  core: { invoke(cmd: string, args?: Record<string, unknown>): Promise<unknown> };
}
const tauri = (globalThis as { __TAURI__?: Tauri }).__TAURI__;
const root = typeof document !== "undefined" ? document.getElementById("root") : null;
if (tauri && root) {
  void mountLogin(root, {
    users: () => tauri.core.invoke("os_login_users") as Promise<LoginState>,
    submit: (user, password) => tauri.core.invoke("os_login_submit", { user, password }),
    guest: () => tauri.core.invoke("os_login_guest"),
  });
}
