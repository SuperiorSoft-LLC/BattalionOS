# Prebaked collection starters

Collection definitions (format 1, checked by `../collection.schema.json`) ready to bake into a plain no-build app:

```
bos-pack bake packages/crud/starters/products.json ../my-products [--views manage,table] [--id my-products] [--force]
bos-pack ../my-products
```

| Starter | Fields |
|---|---|
| `notes.json` | title (text), body (multiline) |
| `products.json` | name, price (number, min 0), sku, category (select), description (multiline), inStock (boolean) |
| `users.json` | name, email (text), role (select: admin, editor, member) |

Without `--views` the baked app mounts `manage` (create, read, edit, delete) then `table`. The `text` kind has no
pattern option yet, so `email` is plain text with a length cap. A shop or a blog is a set of these files.
