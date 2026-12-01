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
3. **Write:** the OS window comes forward with a prompt: the app, the agent, the action's title and **every argument exactly**
   (each item of a list on its own row). A list is still one request, so **a week of shifts is ONE approval**
   ("Allow all 7"). **Decline:** the app is never asked; the agent reads `declined`. Closing the prompt is not an answer.
4. **Allow, or a read:** the OS opens the app (it starts when stopped) and tells its page; the page runs the handler and
   answers. The agent reads `done` with the result, or `failed`.

## Why the app's page, not the OS, writes

The OS could write an app's records itself, but it would bypass the app's own checks (a calendar refuses an end before the
start) and know the app's file layout. Instead the OS only carries the call: the app decides what a call means, and the open
window refreshes because its own store made the change. When the app is not open, the OS opens it rather than writing behind
its back. The cost: the app's window appears; that is also how the person sees what changed.

## Safety

- Only the person's click in the OS window (`os_action_answer`, shell only) runs a write. Nothing in a request is read as an answer.
- Only the app the request names can take or answer it, and only a call handed to it.
- The OS knows no action by name: `write` comes from the installed manifest of the named app, not from the request.
