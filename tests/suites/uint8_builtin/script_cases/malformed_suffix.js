var a = Uint8Array.fromBase64("AAAAAA==");
var n = 0;
try {
  a.setFromHex("12xx");
} catch (e) {
  if (e instanceof SyntaxError) n++;
}
var first = a.at(0);
try {
  a.setFromBase64("AQID?");
} catch (e) {
  if (e instanceof SyntaxError) n++;
}
n === 2 && first === 18 && a.toHex() === "01020300";
