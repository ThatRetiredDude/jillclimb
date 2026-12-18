let log = "",
  a = new Uint8Array(2),
  src = {
    get length() {
      log += "l";
      return 2;
    },
    get 1() {
      log += "g";
      return a[0];
    },
  };
function C(n) {
  log += "c";
  src[0] = 7;
  return a;
}
function map(x, i) {
  log += x;
  if (i) throw a;
  return 8;
}
try {
  Uint8Array.from.call(C, src, map);
} catch (e) {
  if (e === a) log += "e";
}
log === "lc7g8e" && a[0] === 8 && a[1] === 0;
