// SPDX-License-Identifier: MPL-2.0
// The no-Node way in: `mount(element, {...})` draws a view into a plain page. The prebuilt `dist/battalion-crud.js`
// (React inside) exports it, so an app of plain files (templates/plain-app of BattalionOS) uses the views with no build.
import { StrictMode, type ComponentType } from "react";
import { createRoot } from "react-dom/client";
import { BUILTIN_KINDS, type FieldKind } from "./fields";
import { parseCollection, type Collection } from "./schema";
import { appStore, fsStore, memoryStore, readDefinition, writeDefinitionIfMissing, type OsCall, type OsEvents, type RecordStore, type StoreOptions } from "./stores";
import type { Can } from "./access";
import { RelationSourceProvider, rulesOf, type RelationSource } from "./kind-fields";
import { filesRelationSource } from "./relations";
import { checksOf, CollectionProvider, CollectionView, CreateView, ReadView } from "./views";
import { ManageView } from "./edit";
import { TableView } from "./list";
import { followOsTheme } from "./theme";

// CRUD-INT-4: listen for the OS theme as soon as the library loads. The OS sends `os_theme` on the frame's load event; a page
// that awaits anything before mount() (a baked app fetches collection.json) would miss it and fall back to
// prefers-color-scheme. followOsTheme is a no-op outside a frame and runs once per window; mount() still calls it.
followOsTheme();

export interface MountOptions {
  /** The collection definition (an object or its JSON text). It is checked; a bad one is shown, not mounted. */
  collection: unknown;
  /** One OS call (`frameTransport(...).send`, `bos.call`). Without it the records stay in memory. */
  os?: OsCall;
  /** `files` (default with `os`): shared JSON files under `root`; `app`: the app's own store; `memory`. */
  storage?: "files" | "app" | "memory";
  /** The folder of the collections (`files`). Default `Collections`. */
  root?: string;
  /** `files`: use the definition kept beside the records when there is one (default true). */
  useKeptDefinition?: boolean;
  /** `files`: write `collection` beside the records when none is kept there yet (default true). */
  keepDefinition?: boolean;
  /**
   * Which view: the whole page (default), the create form, the read list, the page with Edit and Delete, or the table.
   * A list draws those views one after another over the same records (`["manage", "table"]`).
   */
  view?: MountView | readonly MountView[];
  kinds?: Readonly<Record<string, FieldKind>>;
  /** Where relation fields find the other collection's records. Default with `files`: those collections' kept files. */
  relations?: RelationSource;
  /** `files`: the page's OS events (`bos.onEvent`), so the store can watch its folder and lists follow other apps' writes. */
  onEvent?: OsEvents;
  /** BLOG-1: access control (access.ts): reads filtered, refused writes `forbidden`, the views hide what is not allowed. */
  can?: Can;
  /** BLOG-1: change the values of every create and update before the check (`StoreOptions.beforeWrite`). */
  beforeWrite?: StoreOptions["beforeWrite"];
}

export type MountView = "page" | "create" | "read" | "manage" | "table";
const VIEWS: Record<MountView, ComponentType> = { page: CollectionView, create: CreateView, read: ReadView, manage: ManageView, table: TableView };

export interface Mounted {
  collection: Collection;
  store: RecordStore;
  unmount(): void;
}

function showProblem(el: Element, text: string): void {
  const p = document.createElement("p");
  p.className = "bcrud-banner";
  p.setAttribute("role", "alert");
  p.textContent = text;
  el.replaceChildren(p);
}

/** Draw a view of one collection into `el`. Rejects (after showing why in `el`) when the definition is bad. */
export async function mount(el: Element, opts: MountOptions): Promise<Mounted> {
  followOsTheme(); // CRUD-9: the default skin takes the OS theme (theme.ts)
  const kinds = { ...BUILTIN_KINDS, ...opts.kinds };
  const types = Object.keys(kinds);
  const rules = rulesOf(kinds);
  const storage = opts.storage ?? (opts.os ? "files" : "memory");
  let parsed = parseCollection(opts.collection, types, rules);
  if (!parsed.ok) {
    const text = "Bad collection definition: " + parsed.problems.map((p) => (p.path ? `${p.path}: ${p.message}` : p.message)).join("; ");
    showProblem(el, text);
    throw new Error(text);
  }
  if (storage === "files" && opts.os) {
    const at = { root: opts.root };
    try {
      if (opts.useKeptDefinition !== false) {
        const kept = await readDefinition(opts.os, parsed.value.slug, at);
        if (kept !== undefined) {
          const k = parseCollection(kept, types, rules);
          if (k.ok) parsed = k;
          else console.warn("battalion-crud: the kept definition is bad, using the app's own", k.problems);
        }
      }
      if (opts.keepDefinition !== false) await writeDefinitionIfMissing(opts.os, parsed.value, at);
    } catch (e) {
      // No files permission, a read-only root: the view still runs on the app's own definition; the list shows the refusal.
      console.warn("battalion-crud:", (e as Error).message);
    }
  }
  const collection = parsed.value;
  const checks = checksOf(kinds);
  const store =
    storage === "files" && opts.os
      ? fsStore(opts.os, collection, { root: opts.root, checks, onEvent: opts.onEvent, beforeWrite: opts.beforeWrite })
      : storage === "app" && opts.os
        ? appStore(opts.os, collection, { checks, beforeWrite: opts.beforeWrite })
        : memoryStore(collection, { checks, beforeWrite: opts.beforeWrite });
  const names: readonly MountView[] = opts.view === undefined ? ["page"] : typeof opts.view === "string" ? [opts.view] : opts.view;
  const Views = names.map((n) => VIEWS[n] ?? CollectionView);
  const View = () => (
    <>
      {Views.map((V, i) => (
        <V key={i} />
      ))}
    </>
  );
  const relations = opts.relations ?? (storage === "files" && opts.os ? filesRelationSource(opts.os, { root: opts.root, types, checks, onEvent: opts.onEvent }) : undefined);
  const root = createRoot(el);
  root.render(
    <StrictMode>
      <CollectionProvider collection={collection} store={store} kinds={opts.kinds} can={opts.can}>
        {relations ? (
          <RelationSourceProvider source={relations}>
            <View />
          </RelationSourceProvider>
        ) : (
          <View />
        )}
      </CollectionProvider>
    </StrictMode>,
  );
  return { collection, store, unmount: () => root.unmount() };
}
