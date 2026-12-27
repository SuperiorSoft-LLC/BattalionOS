// SPDX-License-Identifier: MPL-2.0
import { createRoot } from "react-dom/client";
import "../kit/styles.css";
import { App } from "./App";
import { DidNotLoad } from "./LoadingCover";
import { errText, pickOs } from "./os";
import { errorCode } from "./peers";
import { framedByStranger, tellAround } from "./remoteReady";

// WEB-4: Tauri's `Os` in the desktop shell, the WebSocket one in a browser (os.ts picks; nothing else knows which).
if (!framedByStranger()) {
  void pickOs().then(
    (os) => {
      if (os) createRoot(document.getElementById("root")!).render(<App os={os} />);
    },
    (e) => {
      // PAIR-FIX-1: never a blank page.
      if (errorCode(e) === "address") tellAround("address");
      createRoot(document.getElementById("root")!).render(<DidNotLoad text={errText(e).replace(/\s*\[[a-z_]+\]\s*$/, "")} />);
    },
  );
}
