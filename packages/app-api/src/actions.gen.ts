// SPDX-License-Identifier: Apache-2.0
// GENERATED from crates/battalion-app-api/schemas/actions.schema.json by src/gen.ts. Do not edit: change the schema,
// then run UPDATE_GEN=1 pnpm vitest run test/gen.test.ts.

export type ActionCommand = "os_app_action_take" | "os_app_action_done";
export type ActionSpec = { title: string; write?: boolean; description?: string; preview?: string };
export type ActionCall = { rid: string; action: string; args: unknown; previewOf?: string };
export type PlanChange = { kind?: string; text: string; detail?: string; destructive?: boolean };
export type PlanWarning = { level: "info" | "warn" | "danger"; text: string };
export type PlanImage = { ref: string; digest?: string; signedBy?: string };
export type PlanMemory = { needMb: number; freeMb: number; fits: boolean };
export type PlanPreview = { summary?: string; refused?: string; changes?: PlanChange[]; warnings?: PlanWarning[]; images?: PlanImage[]; memory?: PlanMemory };
export type ActionDoneArgs = { rid: string; ok: boolean; result?: unknown; error?: string };
export type AppActionEvent = { bos: 1; event: "os_app_action" };
