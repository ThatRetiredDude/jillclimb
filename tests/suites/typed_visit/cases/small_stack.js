var a = new Uint8Array([1]);
var n = 220;
function f() {
  return !n || (--n >= 0 && a.every(f));
}
a.every(f) && n === 0;
