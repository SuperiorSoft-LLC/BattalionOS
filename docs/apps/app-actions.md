# App actions agents call

An agent can ask an app to do something through the OS: "add these three events", "list next week". The app's own page does
it, through its own store and rules, so its open window shows the change at once. The person stays in control: anything that
changes something waits for their **Allow**.

## Declare the actions (app.json)

```json
"actions": {
  "events.add":    { "title": "Add events",    "write": true },
  "events.list":   { "title": "List events" },
  "events.update": { "title": "Change events", "write": true },
  "events.delete": { "title": "Delete events", "write": true }
}
```

A name is `a-z` first, then `a-z`, `0-9`, `.`, `-`, `_` (at most 64). `title` (1 to 80 characters) is what the person reads on
the approval. `write: true` = it changes something, so the OS asks first; a read (`write` left out) runs without asking. An app
with actions needs a page (`ui`).

## Run them (the page)

```ts
import { connect } from "@battalionos/app-api";
const bos = connect();
bos.onAction({
  "events.add": async (args) => { /* write through the app's own store */ return { added: 3 }; },
  "events.list": async (args) => [/* ... */],
});
```

What a handler returns is the agent's answer; what it throws is a `failed` answer with the message. Calls run one at a time,
oldest first. A call is given to the page again until it is answered, so a page that reloads loses nothing.

## Ask (the agent)

```
bos-app action <app id> <action> --args '<json>' --agent "<your name>" [--wait <s>]
bos-app action <app id> <action> --args-file args.json --agent "<your name>"
bos-app status <rid> --wait 300
```

(Infantry AI agents: the `infantry_app_action` tool, or `infantry app action`, writes the same request.) One JSON line is
printed: `{"state": "done", "result": ...}`, `declined`, `refused`, `failed`, or `waiting` (exit 2; ask again with `status`).

## The flow

1. The agent writes `<home>/inbox/<rid>.json`: `{"schema":1,"op":"action","id":"<app>","action":"<name>","args":{...},"agent":"<who>"}`.
2. The OS reads it and the app's installed manifest. An app or action that does not exist is `refused` at once.
3. **Write:** (with a `preview`, the app first answers the plan, shown on the prompt; see below) the OS window comes forward with a prompt: the app, the agent, the action's title and **every argument exactly**
   (each item of a list on its own row). A list is still one request, so **a week of shifts is ONE approval**
   ("Allow all 7"). **Decline:** the app is never asked; the agent reads `declined`. Closing the prompt is not an answer.
4. **Allow, or a read:** the OS opens the app (it starts when stopped) and tells its page; the page runs the handler and
   answers. The agent reads `done` with the result, or `failed`.

## Show the plan on the prompt (`preview`)

A write can name one of the app's read actions as its `preview`. The OS then asks the app for the plan before it asks the
person, and the Allow prompt shows that plan (in the look of the Services plan sheet) above the exact arguments.

```json
"actions": {
  "services_install": { "title": "Install a service", "write": true, "preview": "services_plan_preview" },
  "services_plan_preview": { "title": "Plan a change" }
}
```

The preview must be a declared read action (`write` left out) and only a write may have one; the manifest is refused
otherwise. The page answers it like any read, with the same arguments; `call.previewOf` names the write it plans, so one
handler can plan several writes:

```ts
bos.onAction({
  services_plan_preview: async (args, call) => planOf(call.previewOf!, args),   // returns a PlanPreview, changes nothing
  services_install: async (args) => { /* runs only after Allow */ },
});
```

A `PlanPreview` (`@battalionos/app-api`) is `{summary?, refused?, changes?: [{text, kind?, detail?, destructive?}],
warnings?: [{level: "info"|"warn"|"danger", text}], images?: [{ref, digest?, signedBy?}], memory?: {needMb, freeMb, fits}}`.
A `destructive` step is drawn red and turns Allow red. A `kind` the OS knows (`pull`, `create`, `replace`, `remove`, `volume`,
`network`, `secret`, `route`, `backup`, `dependency`, `restore`, `config`) gets its icon; any other kind gets a dot.

- While the plan is coming, the prompt shows a loader and the arguments; Decline works, Allow waits.
- A plan with `refused` shows the reason and **no Allow button**; the OS refuses an Allow for it too (`os_action_answer`).
- A preview that throws: the prompt says the app could not work out the plan, and the person decides on the arguments.
- The plan comes from the app the request names, never from the request: an agent cannot write its own plan.
- The agent keeps reading `waiting` until the person answers.

## Why the app's page, not the OS, writes

The OS could write an app's records itself, but it would bypass the app's own checks (a calendar refuses an end before the
start) and know the app's file layout. Instead the OS only carries the call: the app decides what a call means, and the open
window refreshes because its own store made the change. When the app is not open, the OS opens it rather than writing behind
its back. The cost: the app's window appears; that is also how the person sees what changed.

## Safety

- Only the person's answer runs a write: the click in the OS window (`os_action_answer`, shell only) or, OS-APPROVE-REMOTE-1, the
  same prompt on a paired phone, answered with a signature of the phone's own key bound to the request id and the hash of the
  exact arguments and plan ([app-abi.md](../app-abi.md#approvals-reach-every-paired-device-os-approve-remote-1)). Nothing in a
  request is read as an answer.
- Only the app the request names can take or answer it, and only a call handed to it.
- The OS knows no action by name: `write` comes from the installed manifest of the named app, not from the request.
