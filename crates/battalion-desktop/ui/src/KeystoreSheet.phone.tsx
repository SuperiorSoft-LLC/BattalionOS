// SPDX-License-Identifier: MPL-2.0
// CM-UI3: the phone sibling of KeystoreSheet.tsx: the same create and unlock bodies in the one modal, the body scrolling inside the
// screen (the keyboard takes half of it), and Cancel / the main button as two full-width thumb-sized buttons side by side.
import { AppDialog } from "../kit";
import { CreateBody, SheetButtons, sheetTitle, UnlockBody, useVaultForm, type KeystoreSheetProps } from "./KeystoreSheet";

export function KeystoreSheetPhone({ ks }: KeystoreSheetProps) {
  const kind = ks.sheet?.kind ?? "unlock";
  const f = useVaultForm(kind, ks);
  if (!ks.sheet) return null;
  return (
    <AppDialog open onOpenChange={(open) => !open && !f.busy && ks.cancel()} title={sheetTitle(kind)} footer={<SheetButtons f={f} cancel={ks.cancel} className="grid w-full auto-cols-fr grid-flow-col gap-2 [&>button]:h-11" />}>
      <div className="max-h-[50dvh] overflow-y-auto" data-keystore-phone>
        {kind === "create" ? <CreateBody f={f} why={ks.sheet.why} line={ks.sheet.line} /> : <UnlockBody f={f} why={ks.sheet.why} line={ks.sheet.line} />}
      </div>
    </AppDialog>
  );
}
