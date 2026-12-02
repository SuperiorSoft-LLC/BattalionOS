# Vendored copy (a subset)

The BattalionOS UI kit (`crates/battalion-desktop/ui/kit`, Apache-2.0) at commit `6fac968`: only the files the Services
app draws with, copied unchanged, so it looks exactly like the OS screens and the Armory (the Armory app's vendoring rule):

- `components/`: button, dialog, input, label, separator, switch, tabs, textarea
- `blocks/`: app-dialog, chip, confirm-block, empty-state, field, list-row, meter-bar, panel-card, progress-line,
  refusal-banner, status-dot
- `lib/`: utils, portal, win-tokens; `types.ts`; `styles.css`, `theme.css`, `extensions.css`

`index.ts` (written here, not copied) exports them. Do not edit the copied files: update them by copying newer ones.
