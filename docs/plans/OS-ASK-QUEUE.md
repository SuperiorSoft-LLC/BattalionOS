# OS-ASK-QUEUE-5: BattalionOS owns the permission and input queue

Status: design note plus first step, 2026-12-23. Where this page and the code disagree, the code wins.
Owner's words: the OS in windowed mode queues permissions and takes in sensitive information that is used on the fly (secrets,
approvals); abstract; apps may use it for their own custom inputs; BattalionOS is the main place and the fallback.

## 1. How the OS holds the queue
`crates/battalion-host/src/asks.rs` (`Asks`). One queue per OS, in memory, entries tagged with the person they are for. A request
is `{id, poster, title, body, fields[], deliverTo?, state, values, refs}`. It is the shape OS-ASK-QUEUE-2 gave the agents' queue
(titled form, asker-named fields, kinds `text` `choose` `approve` `hidden`), so an asker faces one shape; the agents' queue is
meant to post into this one later. Nothing in it knows what a request is for (a folder, a token, a consent are all just fields).
States: open, answered, declined, cancelled. Named limits are os.json `asks` (open per asker 5, fields 12, hold time 10 min, ...).
A restart drops open requests (first step); the asker reads `gone`.

## 2. Who posts, who reads, who answers
* **Posts**: an installed app through `ask.post` (every app may ask; the person decides). The OS stamps the asker (id from the
  app's token, name from its manifest), never the poster's words. An agent door is the same call from the OS side (section 6).
* **Reads**: only the asker, `ask.get` (any state; `values` of plain fields, `refs` for hidden ones, never a hidden value).
* **Answers**: only the person, only from the shell window (`os_ask_list`, `os_ask_reply`; shell window only, and only for a
  request of the signed-in person). The `ask.*` capability has no answer call; a test proves it.
* **Window**: the shell opens a BattalionOS window (`AskWindow`, the OS dialog, never native) when `os://ask-request` arrives;
  further requests stack behind it ("n more waiting"); closing = Decline. Another prompt (keystore, origin) goes first.

## 3. Apps' own inputs, and the OS fallback
A field kind `custom:<app id>/<name>` belongs to the named app only (an app cannot name another's). The field carries a
`fallback` (`text` | `choose` | `approve` | `hidden`, default `text`); the OS draws the fallback, so a request is always
answerable and BattalionOS is the fallback for an app with no UI of its own. Next step: the window embeds the app's own page for
its kind (the app's frame, same iframe rules as app pages), the OS keeping the header, the Decline button and the secret chrome.

## 4. Sensitive values: use once, or save
A `hidden` field is typed in the OS window only. The person picks (or the asker restricts with `keep`: `once`, `save`, `either`):
* **Use once, do not store**: the value is held in memory (zeroed on drop) for the one program the request names (`deliverTo`,
  default the asker app). That program calls `ask.take {id, field}`: it works once, only for that program, then the value is
  gone; it also expires after the hold time.
* **Save**: written to the keystore under the asker's own records (an app's namespace, or `ask.<id>` for a non-app asker) under
  the field's `store` name. Needs the keystore unlocked; otherwise the request stays open and the window says why.
The asker's outcome carries only `once` or `saved:<name>`. The value is in no list, event, log, error text or debug print
(proven by a test that searches every outward structure for the typed value). The agent never sees it: an agent posts and names
the program that gets it, or asks for `save` and uses the keystore reference.

## 5. The folder wall
Not in this tree: the folder-permission prompt ("wall") is unmerged, so nothing was moved. When it lands: The OS's folder permission prompt (private folders / path pickers) becomes a request of one `approve`
field (and a path field kind later) posted by the OS itself as a trusted poster (`kind: "os"`). Listed as the next step.

## 6. Agents (decided 2026-12-23: through the hosting app, no new OS token)
An agent has no OS token. It posts through the app that hosts it, which already has app access: the app calls `ask.post` with
`onBehalf {id, name}`. The OS stamps the poster as `agent "<name> via <App>"` with id `<app>/<agent>` and `via` = that app; the
agent's own words cannot name another app. `ask.get`, `ask.cancel` and `ask.list` take `agent`: they then see only that
agent's requests; an app without `agent` sees its own and those of the agents it hosts; another app sees none. Use-once goes
to the hosting app by default (an agent may name another program with `deliverTo`); save goes to the hosting app's records. No
call answers: only the shell window does. A direct OS token for an agent outside any app comes later.
Forwarding side (not built): the agents' `infantry_request` must call `ask.post`/`ask.get`/`ask.list` with `onBehalf`/`agent`
set by the daemon from the session, never by the agent. See the hand-over for where it stands.

## 7. What works / does not (hand-over)
Works (tested): post, stack, owner-only answer, text/choose/approve/hidden, custom-kind ownership and fallback, use-once hand-off
(once, right program only), save to the keystore, locked-keystore refusal, withdraw, per-asker cap, events to the shell, the
window component and its rules (vitest), shell commands and the `ask.*` page and process capability.
Not done: the window was never opened on a screen (nothing may appear on the owner's screen); an installed-app end-to-end run;
the folder wall as a user of the queue; the forwarding on the agents' side (OS side done); app-supplied renderers; phone delivery (deliberately not offered: a
hidden value must not travel); persistence across a restart; Android. Installing: nothing beyond the normal OS build; no setting,
no manifest permission, no data migration.
Pre-existing failures seen on the base branch, not touched: `approvals_guard::remote_answers_handle_every_kind`,
`userpath::...writes_the_registry_value...`.
