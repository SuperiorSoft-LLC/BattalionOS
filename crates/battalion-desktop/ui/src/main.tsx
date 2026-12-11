// SPDX-License-Identifier: MPL-2.0
import { createRoot } from "react-dom/client";
import "../kit/styles.css";
import { App } from "./App";
import { pickOs } from "./os";

// WEB-4: Tauri's `Os` in the desktop shell, the WebSocket one in a browser (os.ts picks; nothing else knows which).
void pickOs().then((os) => {
  if (os) createRoot(document.getElementById("root")!).render(<App os={os} />);
});
