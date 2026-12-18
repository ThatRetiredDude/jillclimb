let caught = false;
try {
  eval("'\\u{110000}'");
} catch (e) {
  caught = e instanceof SyntaxError;
}
const parts = (s => s)`\u{110000}`;
caught && parts[0] === undefined && parts.raw[0] === "\\u{110000}";
