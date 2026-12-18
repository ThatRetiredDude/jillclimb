const unit = "\uDAeF";
const invalid = "a\u0146"; // Low byte looks like an ASCII F.
const a = Uint8Array.fromHex("aB00");
let caught = 0;
try {
  a.setFromHex("fC" + invalid);
} catch (e) {
  if (e instanceof SyntaxError) caught++;
}
try {
  decodeURI("%" + invalid);
} catch (e) {
  if (e instanceof URIError) caught++;
}
caught === 2 && a.toHex() === "fc00"
  && unescape("%" + invalid) === "%" + invalid
  && escape(unit) === "%uDAEF" && unescape("%udAeF") === unit
  && RegExp.escape(unit) === "\\udaef" && JSON.stringify(unit) === "\"\\udaef\""
  && encodeURIComponent("\u00FF") === "%C3%BF"
  && decodeURIComponent("%c3%bF") === "\u00FF";
