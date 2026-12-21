.pragma library
// Syntax colors for code in the chat: one pass of a small tokenizer per language, the result (RichText) is cached.
// html(code, lang, c): c = { kw, str, num, com } color strings. Unknown language -> null (caller shows plain text).
// segments(text): splits a Markdown reply into text and ``` blocks (an unclosed block has closed: false).

var C_LIKE = { line: "//", block: true, q: "\"'`" };
var LANGS = {
  js: { line: "//", block: true, q: "\"'`",
    kw: "const let var function return if else for while do switch case break continue new delete typeof instanceof in of class extends super import export from default async await try catch finally throw yield static get set void this interface type enum implements public private readonly as",
    lit: "true false null undefined NaN Infinity" },
  json: { q: "\"", kw: "", lit: "true false null" },
  sh: { line: "#", q: "\"'", kw: "if then else elif fi for while until do done case esac in function select return exit export local readonly unset set shift source alias", lit: "" },
  py: { line: "#", q: "\"'", tri: true,
    kw: "def class return if elif else for while break continue pass import from as with try except finally raise yield lambda global nonlocal in is not and or assert del async await match case",
    lit: "True False None" },
  rs: { line: "//", block: true, q: "\"",
    kw: "fn let mut const static struct enum impl trait pub use mod crate self Self super match if else for while loop break continue return as in where move ref async await dyn type unsafe extern",
    lit: "true false None Some Ok Err" },
  nix: { line: "#", block: true, q: "\"", kw: "let in with inherit rec if then else assert import or", lit: "true false null" }
};
var ALIAS = { javascript: "js", mjs: "js", jsx: "js", node: "js", typescript: "js", ts: "js", tsx: "js", jsonc: "json",
  bash: "sh", shell: "sh", zsh: "sh", console: "sh", python: "py", python3: "py", rust: "rs" };
for (var k in LANGS) {
  var L = LANGS[k];
  L.kws = {}; L.lits = {};
  L.kw.split(" ").forEach(function (w) { if (w) L.kws[w] = 1; });
  L.lit.split(" ").forEach(function (w) { if (w) L.lits[w] = 1; });
  var alt = [];
  if (L.line) alt.push(L.line.replace(/[/#]/g, "\\$&") + "[^\\n]*");
  if (L.block) alt.push("\\/\\*[\\s\\S]*?(?:\\*\\/|$)");
  var strs = [];
  if (L.tri) strs.push("\"\"\"[\\s\\S]*?(?:\"\"\"|$)", "'''[\\s\\S]*?(?:'''|$)");
  for (var i = 0; i < L.q.length; i++) {
    var q = L.q[i];
    strs.push(q + "(?:\\\\[\\s\\S]|[^" + q + "\\\\" + (q === "`" ? "" : "\\n") + "])*" + q + "?");
  }
  alt.push("(" + strs.join("|") + ")");          // group 1: string
  alt.push("(\\b(?:0x[0-9a-fA-F_]+|\\d[\\d_]*(?:\\.\\d+)?(?:[eE][+-]?\\d+)?)\\b)"); // group 2: number
  alt.push("([A-Za-z_$][\\w$-]*)");              // group 3: word
  // comments must come before strings (alt order), so group numbers above stay 1-3
  L.re = alt.join("|");
}

function esc(s) { return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;"); }
function lang(name) {
  var n = (name || "").toLowerCase();
  n = ALIAS[n] || n;
  return LANGS[n] ? n : "";
}

var cache = {}, cacheN = 0;
function html(code, name, c) {
  var l = lang(name);
  if (!l || code.length > 60000) return null;
  var key = l + "|" + c.kw + c.str + c.num + c.com + "|" + code;
  if (cache[key] !== undefined) return cache[key];
  var L = LANGS[l], re = new RegExp(L.re, "g"), out = "", last = 0, m;
  function span(color, s, it) { return "<span style=\"color:" + color + "\">" + (it ? "<i>" + esc(s) + "</i>" : esc(s)) + "</span>"; }
  while ((m = re.exec(code)) !== null) {
    if (m[0] === "") { re.lastIndex++; continue; }
    out += esc(code.slice(last, m.index));
    last = m.index + m[0].length;
    if (m[1] !== undefined) out += span(c.str, m[0]);
    else if (m[2] !== undefined) out += span(c.num, m[0]);
    else if (m[3] !== undefined) out += L.kws[m[3]] ? span(c.kw, m[0]) : L.lits[m[3]] ? span(c.num, m[0]) : esc(m[0]);
    else out += span(c.com, m[0], true);
  }
  out += esc(code.slice(last));
  out = "<p style=\"white-space:pre-wrap;margin:0\">" + out + "</p>";
  if (cacheN >= 64) { cache = {}; cacheN = 0; }
  cache[key] = out; cacheN++;
  return out;
}

function segments(text) {
  var segs = [], buf = [], lines = text.split("\n"), inCode = false, info = "", code = [];
  function flush() { if (buf.length) { segs.push({ code: false, text: buf.join("\n") }); buf = []; } }
  for (var i = 0; i < lines.length; i++) {
    var ln = lines[i];
    if (!inCode && /^ {0,3}```/.test(ln)) { flush(); inCode = true; info = ln.replace(/^ {0,3}```\s*/, "").split(/\s/)[0]; code = []; }
    else if (inCode && /^ {0,3}```\s*$/.test(ln)) { segs.push({ code: true, lang: info, text: code.join("\n"), closed: true }); inCode = false; }
    else if (inCode) code.push(ln);
    else buf.push(ln);
  }
  if (inCode) segs.push({ code: true, lang: info, text: code.join("\n"), closed: false });
  else flush();
  return segs;
}
