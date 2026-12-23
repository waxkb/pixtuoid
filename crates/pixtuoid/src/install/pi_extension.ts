// @pixtuoid-pi-extension — managed by pixtuoid (connect/disconnect pi in pixtuoid's Sources panel: press s).
//
// pi's transcripts stay pixtuoid's durable authority; this bridge forwards
// ONLY what they can never carry — pre-persist presence, the run's brackets
// (a transcript records none), and the clean exit — into the `pixtuoid-hook`
// shim.
// It NEVER blocks pi: it registers NO gating handlers (pi's `tool_call` gate
// fails CLOSED on a throw), and every handler is try/catch'd. The send is
// synchronous and bounded by the shim's own write-timeout watchdog, which
// always exits 0 — the one thing awaited during pi's process exit, so a
// detached child would lose the race (`core/agent-session-runtime.ts:194-200`,
// `modes/print-mode.ts:46-52`).
//
// Privacy allowlist: event type, session file/id, cwd, process.pid and a locally
// minted run key. Never prompts, messages, tool arguments, tool results, or
// model output.
//
// HOOK_PATH is baked in at install time (a JSON-encoded absolute path). Safe
// to delete — disconnecting pi in pixtuoid's Sources panel replaces this
// with a removed-marker stub. Already-running pi sessions load extensions at
// startup, so they must restart (or `/reload`) to pick this up.
import type {
  ExtensionAPI,
  ExtensionContext,
  ExtensionFactory,
} from "@earendil-works/pi-coding-agent"
import { spawnSync } from "node:child_process"

const HOOK_PATH: string = "{{HOOK_PATH_JSON}}"

export default ((pi: ExtensionAPI) => {
  // The run key: neither agent event carries one, and a run's two brackets must
  // name the same turn. Process-unique, not a bare counter: a resumed session
  // file keeps its identity across processes, so a counter would repeat a dead
  // life's keys.
  const boot = `${process.pid}.${Date.now()}`
  let runs = 0
  let run = ""
  const forward = (type: string, ctx: ExtensionContext, extra: Record<string, unknown> = {}) => {
    try {
      const payload: Record<string, unknown> = { type, ...extra }
      // The CONTEXT's session, not the event's copy: ctx names the FILE both
      // transports key on.
      try {
        payload.sessionFile = ctx.sessionManager.getSessionFile()
      } catch {}
      try {
        payload.sessionId = ctx.sessionManager.getSessionId()
      } catch {}
      if (typeof ctx.cwd === "string") payload.cwd = ctx.cwd
      // The pi process pid (extensions run in-process) — the PluginStamp
      // channel: focus and the abrupt-exit watch ride it.
      payload._pid = process.pid
      spawnSync(HOOK_PATH, ["--source", "pi"], {
        input: JSON.stringify(payload),
        stdio: ["pipe", "ignore", "ignore"],
      })
    } catch {
      // Best-effort: a broken shim must never surface in pi.
    }
  }
  // Observe-only lifecycle events; the decoder
  // (`pixtuoid-core/src/source/pi.rs`) claims exactly this set. Each
  // registration is try/catch'd so one unknown event name cannot take the
  // whole bridge down.
  const observe = (register: () => void) => {
    try {
      register()
    } catch {}
  }
  observe(() => pi.on("session_start", (_event, ctx) => forward("session_start", ctx)))
  observe(() => pi.on("session_shutdown", (_event, ctx) => forward("session_shutdown", ctx)))
  // One bracket per agent run: `agent_settled` is the final one, after retries,
  // compaction and queued follow-ups, and an abort reaches it too
  // (`docs/extensions.md` "agent_start / agent_end / agent_settled").
  observe(() =>
    pi.on("agent_start", (_event, ctx) => {
      run = `${boot}.${++runs}`
      forward("agent_start", ctx, { turn: run })
    }),
  )
  observe(() =>
    pi.on("agent_settled", (_event, ctx) =>
      forward("agent_settled", ctx, run ? { turn: run } : {}),
    ),
  )
}) satisfies ExtensionFactory
