// SPDX-License-Identifier: MPL-2.0
// BOS-SDK-LIGHT-1: the no-build template (templates/plain-app) ships the frame transport as plain JavaScript. That file is
// not a second implementation: it is src/transport.ts with the types taken out (TypeScript's own transpile), kept fresh here.
// Regenerate: UPDATE_GEN=1 pnpm vitest run test/plain.test.ts
import * as ts from "typescript";
import { describe, expect, it } from "vitest";
import source from "../src/transport.ts?raw";
import current from "../../../templates/plain-app/bos-frame.js?raw";

const HEADER =
  "// GENERATED from packages/app-api/src/transport.ts (the one frame transport, REF-BOS-T1) by packages/app-api/test/plain.test.ts.\n" +
  "// Do not edit: change transport.ts, then run UPDATE_GEN=1 pnpm vitest run test/plain.test.ts in packages/app-api.\n";

export function plainTransport(src: string): string {
  const out = ts.transpileModule(src.replace(/\r\n/g, "\n"), {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext, removeComments: false },
  }).outputText;
  // LICENSE-FIX-1: the source is MPL-2.0, the copy shipped in a template is Apache-2.0.
  return HEADER + out.replace(/\r\n/g, "\n").replace("SPDX-License-Identifier: MPL-2.0", "SPDX-License-Identifier: Apache-2.0");
}

describe("plain-app bos-frame.js", () => {
  it("is transport.ts without its types", async () => {
    const want = plainTransport(source);
    const env = (globalThis as { process?: { env: Record<string, string | undefined> } }).process?.env ?? {};
    if (env.UPDATE_GEN) {
      const fs = (await import(/* @vite-ignore */ "node:" + "fs")) as { writeFileSync(p: URL, s: string): void };
      fs.writeFileSync(new URL("../../../templates/plain-app/bos-frame.js", import.meta.url), want);
      return;
    }
    expect(current.replace(/\r\n/g, "\n")).toBe(want);
  });

  it("calls the OS the same way: {bos: 1, id, cmd, args} out, the answer by id back", async () => {
    const mod = (await import(/* @vite-ignore */ "data:text/javascript," + encodeURIComponent(plainTransport(source)))) as typeof import("../src/transport");
    const sent: unknown[] = [];
    let handler: ((e: { source?: unknown; data: unknown }) => void) | undefined;
    const parent = { postMessage: (m: unknown) => sent.push(m) };
    const self = { addEventListener: (_: "message", fn: typeof handler) => (handler = fn), removeEventListener() {} };
    const t = mod.frameTransport(parent, self as never);
    const p = t.send("os_store_get", { key: "clicks" });
    expect(sent).toEqual([{ bos: 1, id: "app-api-1", cmd: "os_store_get", args: { key: "clicks" } }]);
    handler!({ source: parent, data: { bos: 1, id: "app-api-1", ok: true, result: 3 } });
    expect(await p).toBe(3);
  });
});
