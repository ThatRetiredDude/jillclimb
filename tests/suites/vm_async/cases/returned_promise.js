var n = 0;
async function f(x) {
  n = 1;
  var v = await x;
  n = 2;
  return v * 2;
}
var p = f(21);
p.then(v => n = v);
n;
