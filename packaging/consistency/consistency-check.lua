-- consistency-check (CONSIST-1, owner 2026-12-12: "It is time to test and maintain consistencies."): after a ticket enters done,
-- when the ticket touched BattalionOS, run the consistency check (packaging/consistency/check.mjs in the BattalionOS checkout) and post
-- its PASS/FAIL table as a comment on that ticket. A FAIL comment says "needs owner" (the needs-owner-alert hook raises the system
-- alert) and goes on the owner's attention list.
-- Hook: on="lane enter done". Args:
--   repo     REQUIRED: the BattalionOS checkout to run in (read only; the check writes its reports under that checkout's
--            .qa-build/consist/reports). Kept in the hook's args, not here.
--   flags    extra check.mjs options (default "": the phone is skipped by itself when no emulator is attached)
--   match    text that marks a BattalionOS ticket in its title/description or changed files (default "battalionos")
--   timeoutSec  (default 1500)
-- Kept in the BattalionOS repo at packaging/consistency/consistency-check.lua; docs/consistency.md.
local a = input.args or {}
local rs = input.results or {}
local tid = tostring(a.ticketId or a.ticket or a.id or "")
if tid == "" then return end
local repo = a.repo
if not repo or repo == "" then ih.log("consistency-check: no repo in the hook args; nothing run"); return end
local match = string.lower(a.match or "battalionos")

if input.phase == 1 or not input.phase then
  ih.call("infantry_ticket_get", {ticketId = tid})
  ih.call("infantry_ticket_files", {ticketId = tid})
  ih.again()
  return
end

if input.phase == 2 then
  -- Phase 2: rs[1] = ticket_get, rs[2] = ticket_files.
  local seen = string.lower(tostring(rs[1] and rs[1].text or "") .. "\n" .. tostring(rs[2] and rs[2].text or ""))
  if not seen:find(match, 1, true) then
    ih.log("ticket " .. tid .. " did not touch BattalionOS; no check")
    return
  end
  -- PowerShell, because the daemon's scripting.exec.allow names it; -Command (not a .ps1 file, which the execution policy may
  -- refuse) runs node and always ends 0, so the result comes back here; the check's own exit code is the last line,
  -- CONSIST_EXIT=<n>. A checkout without the check answers CONSIST_EXIT=3.
  local command = {"powershell", "-NoProfile", "-Command",
    "if (Test-Path packaging/consistency/check.mjs) { node packaging/consistency/check.mjs " .. (a.flags or "") ..
    "; 'CONSIST_EXIT=' + $LASTEXITCODE } else { 'CONSIST_EXIT=3 (no packaging/consistency/check.mjs in " .. repo .. ")' }; exit 0"}
  ih.exec{command = command, cwd = repo, timeoutSec = tonumber(a.timeoutSec) or 1500}
  ih.again()
  return
end

-- input.results keeps the results of every phase, in order: the exec is the last one.
local r = rs[#rs] or {}
local j = r.json or {}
local out = tostring(j.stdoutTail or r.text or "")
local code = out:match("CONSIST_EXIT=(%d+)")
local ok = code == "0"
local tableStart = out:find("| platform | check |", 1, true)
local body = tableStart and out:sub(tableStart) or out
body = body:gsub("\nCONSIST_EXIT=%d+[^\n]*", "")
if #body > 6000 then body = body:sub(-6000) end
-- No check in that checkout yet (exit 3, e.g. the owner's branch before it carries CONSIST-1): a plain note, no owner alert.
if code == "3" then
  ih.call("infantry_ticket_comment", {ticketId = tid, kind = "note", state = "resolved",
    body = "Consistency check not run: " .. (out:match("CONSIST_EXIT=3 %(([^)]*)%)") or ("no check in " .. repo)) .. "."})
  return
end
local head
if ok then head = "Consistency check PASS (desktop, browser, phone) after this ticket entered done."
elseif j.timedOut then head = "CONSISTENCY FAIL, needs owner: the check timed out after " .. tostring(a.timeoutSec or 1500) .. "s."
else head = "CONSISTENCY FAIL, needs owner: a platform drifted (exit " .. tostring(code or "?") .. "). Each FAIL row names the platform, the check and its evidence." end
ih.call("infantry_ticket_comment", {ticketId = tid, kind = "note", body = head .. "\n\n" .. body})
if not ok then
  ih.call("infantry_attention_raise", {kind = "consistency", outcome = "consistency_fail", ticketId = tid,
    detail = (head .. "\n" .. body):sub(1, 1990)})
end
