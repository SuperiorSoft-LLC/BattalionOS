// SPDX-License-Identifier: MPL-2.0
// GENERATED from crates/battalion-app-api/schemas/fs.schema.json by src/gen.ts. Do not edit: change the schema,
// then run UPDATE_GEN=1 pnpm vitest run test/gen.test.ts.

export type FsCall = "os_fs_list" | "os_fs_stat" | "os_fs_read" | "os_fs_watch" | "os_fs_unwatch" | "os_fs_roots" | "os_fs_write" | "os_fs_mkdir" | "os_fs_rename" | "os_fs_copy" | "os_fs_trash" | "os_fs_delete" | "os_fs_cancel";
export type FsErrorCode = "no_root" | "bad_path" | "leaves_root" | "not_found" | "not_a_folder" | "not_a_file" | "not_text" | "too_many_watches" | "no_such_watch" | "bad_args" | "io" | "is_root" | "exists" | "too_large" | "not_empty" | "unauthorized" | "origin" | "busy" | "no_route" | "unsupported" | "unreachable" | "cancelled" | "permission" | "not_available" | "timeout" | "private";
export type FsRootId = string;
export type FsRootKind = "local" | "remote" | "peer";
export type FsRootStatus = "online" | "offline" | "connecting" | "locked" | "unpaired";
export type FsRoot = { id: FsRootId; label: string; kind: FsRootKind; writable: boolean; trash: boolean; status?: FsRootStatus };
export type FsRootsArgs = { retry?: FsRootId };
export type FsRootStatusEvent = { bos: 1; event: "os_fs_root_status"; root: FsRootId; status: FsRootStatus };
export type FsKind = "file" | "dir" | "link";
export type FsEncoding = "text" | "base64";
export type FsEntry = { name: string; kind: FsKind; size: number; modified: number | null };
export type FsListArgs = { root?: FsRootId; path?: string; cursor?: string; limit?: number };
export type FsList = { entries: FsEntry[]; cursor: string | null; hidden?: number };
export type FsStat = { name: string; kind: FsKind; target: "file" | "dir"; size: number; modified: number | null; created: number | null; readonly: boolean; display: string };
export type FsReadArgs = { root?: FsRootId; path: string; offset?: number; length?: number; as?: FsEncoding };
export type FsRead = { data: string; size: number; offset: number; length: number; eof: boolean };
export type FsWriteArgs = { root?: FsRootId; path: string; data: string; as?: FsEncoding; overwrite?: boolean; append?: boolean };
export type FsWrite = { size: number; total?: number };
export type FsCopyArgs = { root?: FsRootId; from: string; to: string; toRoot?: FsRootId; job?: string };
export type FsCopy = { entries: number; bytes?: number };
export type FsCancelArgs = { job: string };
export type FsProgressEvent = { bos: 1; event: "os_fs_progress"; job: string; entries: number; totalEntries: number; bytes: number; totalBytes: number };
export type FsWatch = { watch: string };
export type FsChange = "created" | "changed" | "removed";
export type FsChangedEvent = { bos: 1; event: "os_fs_changed"; watch: string; root?: FsRootId; path: string | null; change: FsChange | null };
