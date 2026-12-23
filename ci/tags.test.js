// node ci/tags.test.js
const assert = require("assert"), fs = require("fs"), path = require("path");
const src = fs.readFileSync(path.join(__dirname, "../Tags.js"), "utf8").replace(".pragma library", "");
const T = new Function(src + "; return { split, join, parts, typed, lookup };")();

const cat = ["meta/muse", "meta/muse:free", "qwen3:8b", "qwen3:30b", "a/other:free"];
assert.deepStrictEqual(T.parts("meta/muse:free:nitro", cat), { base: "meta/muse", options: ["", "free"], listed: "free", yours: ["nitro"] });
assert.deepStrictEqual(T.parts("meta/muse:nitro:free", cat).yours, ["nitro"]);   // typed by hand in another order
assert.deepStrictEqual(T.parts("meta/muse", cat).yours, []);
assert.deepStrictEqual(T.parts("qwen3:8b", cat), { base: "qwen3", options: ["8b", "30b"], listed: "8b", yours: [] });   // no bare id: no "none"
assert.deepStrictEqual(T.parts("x/y:online/exa", []), { base: "x/y", options: [], listed: "", yours: ["online/exa"] });
assert.strictEqual(T.join("meta/muse", "free", ["nitro", "floor"]), "meta/muse:free:nitro:floor");
assert.strictEqual(T.join("meta/muse", "", []), "meta/muse");
const odd = T.split("ft:gpt-4o:org::abc");
assert.strictEqual(T.join(odd.base, "", odd.tags), "ft:gpt-4o:org::abc");
assert.deepStrictEqual(T.typed(" :free:nitro, floor "), ["free", "nitro", "floor"]);
const map = { "m": 1, "m:free": 2 };
assert.strictEqual(T.lookup(map, "m:free:nitro"), 2);
assert.strictEqual(T.lookup(map, "m:nitro"), 1);
assert.strictEqual(T.lookup(map, "z:nitro"), undefined);
assert.strictEqual(T.lookup(undefined, "m"), undefined);
console.log("ok");
