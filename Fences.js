.pragma library
// Splits a Markdown reply into text and ``` blocks: segments(text) -> [{ code, lang, text, closed }]
// (an unclosed block, still streaming, has closed: false). The coloring itself is `irori-agent highlight`.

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

// Qt loads a Markdown image as soon as it is shown, which would send what's in its URL out without a card.
// A zero-width space after "!" leaves the "!" and a link to click (`vec![0]` in inline code looks the same).
function noImages(text) { return text.replace(/!(?=\[)/g, "!\u200B"); }
