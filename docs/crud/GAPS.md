# CRUD SDK gaps found by a blog (BLOG-1)

A quick blog app was built on `@battalion/crud` (`battalion-crud/apps/blog`, branch `blog-1`): posts and authors, an
admin, a public reader and four roles. Every place the SDK could not do what the blog needed is listed here, with how it
was filled in the SDK (generically: no blog words in `packages/crud`) or why it was deferred.

All additions are **additive**: no existing export, signature or default changed, and with none of the new options set
every view and store behaves exactly as before. The 154 tests that existed still pass unchanged; 19 new ones cover the
additions (`test/gaps.test.tsx`, 3 new shared cases in `test/collection-cases.json`, also run by `bos-pack bake`).

| # | Gap the blog hit | Filled / deferred | How |
|---|---|---|---|
| 1 | **Access control**: hide create/edit/delete, filter reads, "author edits own, editor all, viewer reads published" | **Filled** | `access.ts`: a policy is one function `Can = (action, record?, values?) => boolean` (`create`, `read`, `update`, `delete`). `guardStore(store, can)` applies it at the data: `list`/`get` keep only readable records, writes are refused with `StoreError` code `forbidden` before anything is written. `<CollectionProvider can>` (and `mount({can})`) wraps its store with it and puts `can` on `useCollection()`; `CreateView` draws nothing when `can("create")` is false, `ManageView` shows Edit/Delete per record only when allowed. The SDK knows no users or roles: the app's `can` closes over its own user and rules. No `can` = everything allowed = the old behaviour. |
| 2 | **Unique slug** | **Filled** | Field option `unique: true` (any type). Every store refuses a create or update that repeats another record's value (text compared without case, empty values never compared), with code `invalid` and the field named, so the form shows it on the field. `uniqueErrors()` is exported for custom stores. Not atomic across apps (two creates at the same instant can both pass); documented. |
| 3 | **Slug made from the title** | **Filled** | Text option `slugFrom: "<field>"`: an empty value is made from that field by `slugify()` (exported) inside `checkValues`, so the form, a store, a script and an agent all get the same slug. `parseCollection` checks it names another field. |
| 4 | **Long text in Markdown, rendered** | **Filled** | Kind `markdown` (opt-in, see below): the source in a text area, the display renders a safe subset (`markdown.ts`: headings, emphasis, code, lists, quotes, rules, links, images). Every source character is escaped first; a link or image keeps only an http(s), mailto, relative or `#` url. `renderMarkdown()` and `markdownText()` are exported. No dependency (+~2 KB). |
| 5 | **Tags** | **Filled** | Kind `tags` (opt-in): kept as a JSON array of unique trimmed strings; the input is one comma-separated box; options `maxItems`, `maxLength`; displayed as chips. Table filter and `where` both see the labels. |
| 6 | **Published-only list, filter by status** | **Filled** | `ListQuery.where` / `useRecordList({where})` / `TableView where`: field equality; a list value means "any of"; a list field (tags) matches when it holds the value. Applied before the text filter, so the pager counts are right. `matchesWhere()` exported. |
| 7 | **Draft/publish: set the publish date when a post is published; default the author to the person** | **Filled** | `StoreOptions.beforeWrite(values, current)` (and `mount({beforeWrite})`): changes the values of every create and update before the check, seeing the stored record on an update. A generic lifecycle hook; the rule itself lives in the app. |
| 8 | **Image / media field** | **Partly filled; upload deferred** | Text `format: "url"` (http/https only, `type="url"` input) holds a cover image address, and Markdown `![alt](url)` embeds images. An upload field (pick a file, store it beside the records, keep its path) is deferred: it needs a decision on where media files live (`Collections/<slug>/media/`?), size limits as settings, and an OS file picker call; it is a store and kind design of its own. |
| 9 | **Rich text (WYSIWYG)** | **Deferred** | Markdown covers the blog. A rich-text editor is a large dependency, against the "keep it light" rule; an app can register one as its own kind (`kinds={{richtext: myKind}}`) today. |
| 10 | **Sort by any field, pagination** | **Already there** | `useRecordList` / `TableView` sort and page (CRUD-4). The reader sorts by `publishedAt`, 4 per page, with `Pager`. |
| 11 | **Who is the user** | **Out of scope (app)** | The SDK takes no stance on identity: the blog picks the person from its own `authors` collection ("Acting as"). Real sign-in belongs to the OS / the future CMS service, which then hands the app a user for its `can`. |
| 12 | **Table count with `where`** | **Deferred (cosmetic)** | `TableView`'s heading counts every record (`total`), not the `where` subset, when no text filter is typed. Changing `total` would change an existing meaning; an app shows `list.matched` itself (the blog does). A `countOf` prop could follow. |
| 13 | `slugFrom` cross-check in `bos-pack bake` | **Deferred** | `collection.schema.json` now lists `unique`, `slugFrom` and the `url` format, so bake accepts and type-checks them; that `slugFrom` names another field is checked by `parseCollection` only (noted in `x-crossRules`). One Rust line when bake needs it. |

## Why `markdown` and `tags` are opt-in kinds

Adding them to `BUILTIN_FIELD_TYPES` would change the list every existing message, test and `bos-pack bake` reads (an
existing test pins the "known types" message). They ship as `EXTRA_KINDS` instead, registered like any custom kind:

```tsx
<CollectionProvider collection={c} store={s} kinds={EXTRA_KINDS} can={can}>...</CollectionProvider>
parseCollection(doc, Object.keys({...BUILTIN_KINDS, ...EXTRA_KINDS}), rulesOf({...BUILTIN_KINDS, ...EXTRA_KINDS}))
fsStore(os, c, { checks: checksOf({...BUILTIN_KINDS, ...EXTRA_KINDS}) })
mount(el, { collection, os, kinds: EXTRA_KINDS })
```

Promoting them to built-in is a one-line change once the owner wants it (and the "known types" message updated).

## Size

`dist/battalion-crud.js`: 265,709 → 272,568 bytes (+6,859 B, +2.6 %); gzip 84.5 KB.
