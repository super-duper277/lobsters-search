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
const search = (query, source = "both", limit = 10) => {
  self.onmessage({ data: { query, source, newest: false, limit, id: 1 } });
  return reply;
};
const home = search("");
assert.ok(home.total > 0 && home.total <= count);
assert.equal(home.hits.length, home.total);
const sites = {
  lobsters: "https://lobste.rs/s/",
  hacker_news: "https://news.ycombinator.com/item?id=",
};
for (const source of Object.keys(sites)) {
  const expected = home.hits.filter(hit => hit.source === source);
  const filtered = search("", source);
  assert.equal(filtered.total, expected.length);
  assert.deepEqual(filtered.hits, expected);
  const ids = expected.map(hit => hit.short_id);
  assert.ok(ids.length <= 5);
  assert.equal(new Set(ids).size, ids.length);
}
let latest = Infinity;
for (const story of home.hits) {
  assert.ok(story.created_at <= latest);
  latest = story.created_at;
  assert.ok(Object.hasOwn(sites, story.source));
  assert.ok(story.score === null || Number.isInteger(story.score));
  if (story.source === "hacker_news") {
    assert.equal(story.comment_count, null);
    assert.equal(story.comment_match, null);
  } else {
    assert.ok(Number.isInteger(story.comment_count));
  }
  const byId = search(story.short_id);
  assert.ok(byId.hits.some(hit => hit.source === story.source && hit.short_id === story.short_id));
  const thread = search(sites[story.source] + story.short_id);
  assert.deepEqual(thread.hits, [story]);
}
const [first] = home.hits;
const day = new Date(first.created_at * 1000).toISOString().slice(0, 10);
const dated = search(day, "both", count);
assert.ok(dated.hits.some(hit => hit.source === first.source && hit.short_id === first.short_id));
console.log("Wasm loaded and searched " + count + " discussions.");
