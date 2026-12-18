var n;
async function f(x) {
  return x ? 1 + await f(x - 1) : 0;
}
f(256).then(y => n = y);
