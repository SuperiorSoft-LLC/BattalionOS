# Prebaked collection starters

Collection definitions (format 1, checked by `../collection.schema.json`) ready to bake into a plain no-build app:

```
bos-pack bake packages/crud/starters/products.json ../my-products [--views create,read] [--id my-products] [--force]
bos-pack ../my-products
```

| Starter | Fields |
|---|---|
| `notes.json` | title, body |
| `products.json` | name, price, sku, description, inStock |
| `users.json` | name, email, role |

Only the `text` kind exists on this branch. Fields that want `number`, `boolean` or `select` carry a `TODO(CRUD-5)` hint
and switch type when CRUD-5's field kinds land. A shop or a blog is a set of these files.
