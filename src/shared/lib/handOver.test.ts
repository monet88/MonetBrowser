// node --test: the one-time move of tags and folders from this window's
// storage into the backend (`npm run test:unit`).
import { test } from "node:test";
import assert from "node:assert/strict";
import { handOver, type KeyStore } from "./handOver.ts";

/** A window's storage. */
function storage(seed: Record<string, string>): KeyStore & { keys: () => string[] } {
  const m = new Map(Object.entries(seed));
  return {
    getItem: (k) => m.get(k) ?? null,
    removeItem: (k) => { m.delete(k); },
    keys: () => [...m.keys()],
  };
}

/** A backend that records each send. Whether it takes one is its own rule
 *  (tags.rs and folders.rs `import_at`), so it answers `taken` as told. */
function backend(taken = true) {
  const sent: Record<string, string | null>[] = [];
  return {
    send: async (raw: Record<string, string | null>) => { sent.push(raw); return taken; },
    sent,
  };
}

const TAGS = JSON.stringify({ version: 1, tags: [{ id: "t-vip", name: "VIP", color: "violet" }], byProfile: {} });

test("what an older build kept goes over once, and its key is gone", async () => {
  const s = storage({ "monet.tags": TAGS, "monet.lang": "en" });
  const b = backend();
  assert.equal(await handOver(s, ["monet.tags"], b.send), true);
  assert.deepEqual(b.sent, [{ "monet.tags": TAGS }]);
  assert.deepEqual(s.keys(), ["monet.lang"]);
  // The next start finds nothing to send.
  assert.equal(await handOver(s, ["monet.tags"], b.send), false);
  assert.equal(b.sent.length, 1);
});

test("a key found again is sent again and goes, even when the backend had its copy already", async () => {
  // Another window, or an older build run since: the backend answers false
  // and keeps what it had; this window still drops the key.
  const again = storage({ "monet.tags": JSON.stringify({ version: 1, tags: [], byProfile: {} }) });
  const b = backend(false);
  assert.equal(await handOver(again, ["monet.tags"], b.send), true);
  assert.equal(b.sent.length, 1);
  assert.deepEqual(again.keys(), []);
});

test("keys that go together go in one send, a missing one as null", async () => {
  const s = storage({ "monet.folders": "[\"Empty1\"]" });
  const b = backend();
  assert.equal(await handOver(s, ["monet.folders", "monet.folderMeta"], b.send), true);
  assert.deepEqual(b.sent, [{ "monet.folders": "[\"Empty1\"]", "monet.folderMeta": null }]);
  assert.deepEqual(s.keys(), []);
});

test("a send that fails keeps the keys for the next start", async () => {
  const s = storage({ "monet.tags": TAGS });
  await assert.rejects(handOver(s, ["monet.tags"], () => Promise.reject(new Error("disk full"))));
  assert.deepEqual(s.keys(), ["monet.tags"]);
  const b = backend();
  assert.equal(await handOver(s, ["monet.tags"], b.send), true);
  assert.deepEqual(b.sent, [{ "monet.tags": TAGS }]);
});

test("nothing kept, or storage blocked: nothing is sent", async () => {
  const b = backend();
  assert.equal(await handOver(storage({ "monet.lang": "en" }), ["monet.tags"], b.send), false);
  assert.equal(await handOver(null, ["monet.tags"], b.send), false);
  const blocked: KeyStore = { getItem: () => { throw new Error("SecurityError"); }, removeItem: () => {} };
  assert.equal(await handOver(blocked, ["monet.tags"], b.send), false);
  assert.equal(b.sent.length, 0);
});
