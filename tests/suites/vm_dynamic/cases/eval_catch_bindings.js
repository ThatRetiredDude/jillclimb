let got;
try {
  throw 1;
} catch (x) {
  eval("var x=2");
  got = x;
}
got === 2 && x === undefined && delete x && !("x" in globalThis);
