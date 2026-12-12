// SPDX-License-Identifier: MPL-2.0
// GENERATED from crates/battalion-app-api/schemas/window.schema.json by src/gen.ts. Do not edit: change the schema,
// then run UPDATE_GEN=1 pnpm vitest run test/gen.test.ts.

export type Rect = { x: number; y: number; w: number; h: number };
export type WindowKind = "inline" | "float" | "native" | "fill";
export type Presentation = "window" | "modal" | "sheet" | "fullscreen" | "overlay";
export type SheetEdge = "bottom" | "top" | "left" | "right";
export type WindowChrome = { minimize?: boolean; maximize?: boolean; close?: boolean; popOut?: boolean };
export type Size = { w: number; h: number };
export type SnapZone = "left" | "right" | "tl" | "tr" | "bl" | "br";
export type WindowState = "normal" | "minimized" | "maximized" | ({ snap: SnapZone });
export type WindowBadge = { count?: number; text?: string };
export type WindowSpec = { key: string; kind?: WindowKind; title?: string; icon?: string; route?: string; bounds?: Rect; state?: WindowState; chrome?: WindowChrome; resizable?: boolean; minSize?: Size; taskbar?: boolean; presentation?: Presentation; edge?: SheetEdge; parent?: string };
export type Opened = { wid: string; kind: WindowKind; state: WindowState; bounds: Rect; restored: boolean; presentation?: Presentation };
export type WindowInfo = { wid: string; key: string; kind: WindowKind; title: string; icon?: string; badge?: WindowBadge; attention?: boolean; state: WindowState; bounds: Rect; z: number; route?: string; main?: boolean; chrome?: WindowChrome; resizable?: boolean; minSize?: Size; taskbar?: boolean; presentation?: Presentation; edge?: SheetEdge; parent?: string; presentations?: Presentation[] };
export type WindowPatch = { title?: string; icon?: string; badge?: WindowBadge | null; attention?: boolean; bounds?: Rect; presentation?: Presentation; edge?: SheetEdge };
export type WinEvent = ({ change: "state"; wid: string; state: WindowState; bounds: Rect }) | ({ change: "closed"; wid: string }) | ({ change: "focus"; wid: string; z: number; state?: WindowState }) | ({ change: "presentation"; wid: string; presentation: Presentation; edge?: SheetEdge });
