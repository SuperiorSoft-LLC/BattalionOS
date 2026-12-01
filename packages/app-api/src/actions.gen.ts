// SPDX-License-Identifier: Apache-2.0
// GENERATED from crates/battalion-app-api/schemas/actions.schema.json by src/gen.ts. Do not edit: change the schema,
// then run UPDATE_GEN=1 pnpm vitest run test/gen.test.ts.

export type ActionCommand = "os_app_action_take" | "os_app_action_done";
export type ActionSpec = { title: string; write?: boolean; description?: string };
export type ActionCall = { rid: string; action: string; args: unknown };
export type ActionDoneArgs = { rid: string; ok: boolean; result?: unknown; error?: string };
export type AppActionEvent = { bos: 1; event: "os_app_action" };
