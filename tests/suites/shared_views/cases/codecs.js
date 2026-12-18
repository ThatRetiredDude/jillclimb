var all = new Uint8Array(a), part = new Uint8Array(a, 7, 5), count = 0;
all.fill(9);
try {
  part.setFromHex("0123xx");
} catch (e) {
  if (e instanceof SyntaxError) count++;
}
var prefix = part.toHex();
try {
  part.setFromBase64("AQID?");
} catch (e) {
  if (e instanceof SyntaxError) count++;
}
var pair = new Uint8Array(a, 10, 2);
var status = pair.setFromBase64("+/8=");
count === 2 && prefix === "0123090909" && part.toHex() === "010203fbff"
  && part.toBase64() === "AQID+/8="
  && pair.toBase64({ omitPadding: true }) === "+/8"
  && status.written === 2 && all[6] === 9 && all[12] === 9
  && new Uint8Array(a, 7, 0).toHex() === "";
