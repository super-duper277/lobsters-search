import init, { Engine } from "./search.js";

async function loadIndex() {
  const response = await fetch("./index.bin", { cache: "no-cache" });
  if (!response.ok) throw new Error("Could not load index.bin (HTTP " + response.status + ").");
  return new Uint8Array(await response.arrayBuffer());
}

try {
  const wasm = new URL("./search_bg.wasm", import.meta.url);
  const [, bytes] = await Promise.all([init({ module_or_path: wasm }), loadIndex()]);
  const engine = new Engine(bytes);
  self.onmessage = ({ data: { id, query, newest, limit, source } }) => {
    const results = engine.search(query, Date.now() / 1000, newest, limit, source);
    self.postMessage({ id, ...JSON.parse(results) });
  };
  self.postMessage({ count: engine.count });
} catch (error) {
  self.postMessage({ error: error.message });
}
