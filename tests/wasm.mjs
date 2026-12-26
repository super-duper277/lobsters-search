import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

// Exercise the actual worker, substituting local release files for HTTP.
const site = new URL("../dist/", import.meta.url);
globalThis.fetch = async input => {
  const url = new URL(input, site);
  assert.ok(url.href.startsWith(site.href));
  const type = url.pathname.endsWith(".wasm") ? "application/wasm" : "application/octet-stream";
  return new Response(await readFile(url), { headers: { "Content-Type": type } });
};
let reply;
globalThis.self = { postMessage(message) { reply = message; } };
await import("../dist/worker.js");
assert.ok(!reply.error, reply.error);
const { count } = reply;
const first = query => {
  self.onmessage({ data: { query, newest: true, limit: 1, id: 1 } });
  return reply;
};
const recent = first("");
assert.equal(recent.total, count);
assert.equal(recent.hits.length, 1);
const [story] = recent.hits;
assert.ok(["lobsters", "hacker_news"].includes(story.source));
assert.ok(story.score === null || Number.isInteger(story.score));
if (story.source === "hacker_news") {
  assert.equal(story.comment_count, null);
  assert.equal(story.comment_match, null);
} else {
  assert.ok(Number.isInteger(story.comment_count));
}
const day = new Date(story.created_at * 1000).toISOString().slice(0, 10);
const [dated] = first(day).hits;
assert.equal(dated.source, story.source);
assert.equal(dated.short_id, story.short_id);
console.log("Wasm loaded and searched " + count + " discussions.");
