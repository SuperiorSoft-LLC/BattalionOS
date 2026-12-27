// PAIR-FIX-1: runs in every frame of the desktop window before the frame's own scripts. WebView2 gives Tauri's scripts to frames too
// (wry: "scripts are always added to subframes"), so a paired computer's desktop took itself for this one and never loaded. Only the
// window's own page is the desktop. Tauri refuses a frame's calls by origin whether or not this runs; this removes the name, so the
// page in the frame (of any BattalionOS version) uses its own server.
if (window.self !== window.top) delete window.__TAURI__;
