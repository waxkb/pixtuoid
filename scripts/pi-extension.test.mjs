// Contract test for `crates/pixtuoid/src/install/pi_extension.ts`: drives the
// rendered extension the way pi's loader does, calling its default export
// with the API (https://github.com/earendil-works/pi/blob/v1.11.0/packages/coding-agent/src/core/extensions/loader.ts#L686-L705,
// https://github.com/earendil-works/pi/blob/v1.11.0/packages/coding-agent/docs/extensions.md#writing-an-extension),
// over a real recorder.

import assert from "node:assert/strict";
import test from "node:test";
import { POSIX, assertRegisters, assertShimContract, recorded, render } from "./lib/plugin-harness.mjs";

const SOURCE = "pi";

const ctx = {
  cwd: "/r",
  sessionManager: { getSessionFile: () => "/h/.pi/agent/sessions/--r--/2026-12-22T07-16-18-455Z_u.jsonl", getSessionId: () => "u" },
};

/**
 * The extension API surface it touches: `on`, recording each registration.
 * @param {any} module
 * @param {(name: string) => void} [refuse] throws for a name this pi lacks
 */
function load(module, refuse = () => {}) {
  /** @type {Record<string, (ev: unknown, ctx: unknown) => void>} */
  const handlers = {};
  module.default({
    /** @param {string} name @param {(ev: unknown, ctx: unknown) => void} handler */
    on(name, handler) {
      refuse(name);
      handlers[name] = handler;
    },
  });
  return handlers;
}

test("registers exactly the contract's events", async (t) => {
  const { module } = await render(t, SOURCE);
  assertRegisters(SOURCE, Object.keys(load(module)));
});

test("one event pi lacks leaves the others registered", async (t) => {
  const { module } = await render(t, SOURCE);
  const handlers = load(module, (name) => {
    if (name === "session_shutdown") throw new Error(`unknown event ${name}`);
  });
  assert.equal(Object.keys(handlers).length, Object.keys(load(module)).length - 1);
});

test("each event reaches the shim as its own type, with only the allowlist", { skip: !POSIX }, async (t) => {
  const { argvFile, module, outFile } = await render(t, SOURCE);
  const handlers = load(module);
  const secret = { messages: ["SECRET_MESSAGE"], arguments: { command: "SECRET_ARGUMENT" }, result: "SECRET_RESULT" };
  for (const name of Object.keys(handlers)) {
    handlers[name](
      { ...secret, type: name, previousSessionFile: "/h/.pi/agent/p.jsonl", targetSessionFile: "/h/.pi/agent/t.jsonl", reason: "quit" },
      ctx,
    );
  }
  const payloads = await recorded(outFile);
  assert.deepEqual(
    payloads.map((p) => p.type),
    Object.keys(handlers),
  );
  const at = {
    sessionFile: "/h/.pi/agent/sessions/--r--/2026-12-22T07-16-18-455Z_u.jsonl",
    sessionId: "u",
    cwd: "/r",
    _pid: process.pid,
  };
  for (const p of payloads) assert.deepEqual(p, { type: p.type, ...at });
  await assertShimContract(SOURCE, argvFile, payloads);
});

test("an ephemeral session omits sessionFile and still keys on its id", { skip: !POSIX }, async (t) => {
  const { module, outFile } = await render(t, SOURCE);
  const handlers = load(module);
  handlers.session_start({ type: "session_start" }, {
    cwd: "/r",
    sessionManager: { getSessionFile: () => undefined, getSessionId: () => "eph-1" },
  });
  const payloads = await recorded(outFile);
  assert.deepEqual(payloads, [{ type: "session_start", sessionId: "eph-1", cwd: "/r", _pid: process.pid }]);
});

test("a broken session manager or shim never rejects into pi", async (t) => {
  const { module } = await render(t, SOURCE, { shim: "missing" });
  const handlers = load(module);
  const broken = {
    sessionManager: {
      getSessionFile() {
        throw new Error("gone");
      },
      getSessionId() {
        throw new Error("gone");
      },
    },
  };
  for (const name of Object.keys(handlers)) handlers[name]({ type: name }, broken);
});
