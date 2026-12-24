.pragma library
// Model ids with tags: "model:tag[:tag...]", for any provider. What a tag means is the server's business.
// Checked by ci/tags.test.js.

function split(id) {
  var i = id.indexOf(":");
  return i < 0 ? { base: id, tags: [] } : { base: id.slice(0, i), tags: id.slice(i + 1).split(":") };
}

function join(base, listed, yours) {
  return [base].concat(listed ? [listed] : [], yours).join(":");
}

// The tag part of every id in the fetched list with this base; "" = the id without a tag.
function listedFor(base, catalog) {
  return catalog.filter(function (id) { return split(id).base === base; }).map(function (id) { return id.slice(base.length + 1); });
}

// { base, options, listed, yours }: the tags of `id` that come from the list (one entry at most), and the others in order.
function parts(id, catalog) {
  var p = split(id), options = listedFor(p.base, catalog);
  var listed = options.filter(function (o) { return o && o.split(":").every(function (t) { return p.tags.includes(t); }); })
    .sort(function (a, b) { return b.length - a.length; })[0] || "";
  var used = listed.split(":");
  return { base: p.base, options: options, listed: listed, yours: p.tags.filter(function (t) { return !listed || !used.includes(t); }) };
}

// Typed tags: ":nitro", "nitro floor" or ":free:nitro"
function typed(text) { return text.split(/[:\s,]+/).filter(function (t) { return t; }); }

// `map`'s entry for the id, else for the id with its last tags dropped: servers list "m:free" but not "m:free:nitro".
function lookup(map, id) {
  for (;;) {
    if (map && map[id] !== undefined) return map[id];
    var i = id.lastIndexOf(":");
    if (i < 0) return undefined;
    id = id.slice(0, i);
  }
}
