// node ci/fences.test.js: Fences.js keeps a reply's Markdown from loading images.
const fs = require("fs"), assert = require("assert");
const src = fs.readFileSync(__dirname + "/../Fences.js", "utf8").replace(".pragma library", "");
const { noImages } = new Function(src + "; return { noImages };")();
for (const t of ["![a](https://x/?q=1)", "![a][r]\n\n[r]: https://x", "![r]", "!![a](u)", "[![a](u)](v)"])
  assert(!noImages(t).includes("!["), t);
assert.strictEqual(noImages("Hi! [a](u)"), "Hi! [a](u)");
console.log("ok");
