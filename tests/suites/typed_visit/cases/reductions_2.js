var a = new Uint8Array(0);
function f() {
  throw 7;
}
var n = 0;
try {
  a.reduce(f);
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  a.forEach(null);
} catch (e) {
  if (e instanceof TypeError) n++;
}
n === 2 && a.reduceRight(f, undefined) === undefined
  && new Uint8Array([8]).reduce(f) === 8;
