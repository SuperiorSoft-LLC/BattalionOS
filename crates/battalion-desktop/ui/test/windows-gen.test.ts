// SPDX-License-Identifier: MPL-2.0
// WM-5 / REF-GEN-1: the kit's window types are app-api's generated window.gen.ts (one generator, in packages/app-api).
// Its freshness against window.schema.json is packages/app-api/test/gen.test.ts; here the kit must re-export it.
import { describe, expect, it } from "vitest";
import current from "../kit/lib/windows/types.gen.ts?raw";
import type { Rect, WindowInfo } from "../kit/lib/windows/types.gen";

describe("window types", () => {
  it("types.gen.ts re-exports app-api's window.gen.ts", () => {
    expect(current).toContain('export type * from "../../../../../../packages/app-api/src/window.gen";');
    const r: Rect = { x: 0, y: 0, w: 1, h: 1 };
    const w: Pick<WindowInfo, "bounds"> = { bounds: r };
    expect(w.bounds.w).toBe(1);
  });
});
