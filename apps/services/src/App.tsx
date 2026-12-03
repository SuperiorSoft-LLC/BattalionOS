// SPDX-License-Identifier: Apache-2.0
// The Services app: the controller (useServices) owns the state; the platform picks the desktop Shell or its phone sibling;
// the plan sheet and the "Add server" flow sit over either. `preview` = the page runs on the mock engine (the OS does not serve os_services_* yet).
import { FlaskConical } from "lucide-react";
import type { ServicesApi } from "./api";
import { usePlatform } from "./platform";
import { Shell } from "./Shell";
import { ShellPhone } from "./Shell.phone";
import { useOsTheme } from "./theme";
import { AddCatalogDialog } from "./ui/AddCatalog";
import { AddServerDialog } from "./ui/AddServer";
import { ManagerUpdateDialog } from "./ui/ManagerUpdate";
import { RemoveServerDialog } from "./ui/RemoveServer";
import { PlanSheet } from "./ui/PlanSheet";
import { useServices } from "./useServices";
import { RefusalBanner } from "../vendor/kit";

export function App({ api, preview }: { api: ServicesApi; preview?: boolean }) {
  useOsTheme();
  const platform = usePlatform();
  const { m, a, notice } = useServices(api);
  const banners = (
    <>
      {preview && (
        <div role="note" className="flex items-center gap-2 border-b bg-info/10 px-4 py-1.5 text-xs text-info">
          <FlaskConical className="size-3.5 shrink-0" />
          <span>Preview: sample data. Nothing here touches Docker yet.</span>
        </div>
      )}
      {notice && (
        <div className="px-4 pt-3">
          <RefusalBanner text={notice} tone={notice.startsWith("Not added") || notice.startsWith("Not started") ? "danger" : "ok"} onDismiss={a.dismissNotice} />
        </div>
      )}
    </>
  );
  const View = platform === "phone" ? ShellPhone : Shell;
  return (
    <>
      <View m={m} a={a} api={api} banners={banners} />
      <PlanSheet m={m} a={a} />
      <AddServerDialog m={m} a={a} />
      <AddCatalogDialog m={m} a={a} api={api} />
      <ManagerUpdateDialog m={m} a={a} api={api} />
      <RemoveServerDialog m={m} a={a} api={api} />
    </>
  );
}
