var a = new Uint8Array(1), b = new Uint8Array(2), n = 0;
try {
  a.setFromHex("11\u0141");
} catch (e) {
  if (e instanceof SyntaxError) n++;
}
var before = a[0], p = a.setFromHex("11\u0141x");
try {
  b.setFromHex("11\u0141x");
} catch (e) {
  if (e instanceof SyntaxError) n++;
}
n === 2 && before === 0 && p.read === 2 && p.written === 1 && a.toHex() === "11"
  && b.toHex() === "1100";
