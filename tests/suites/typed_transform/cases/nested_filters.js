var a = new Uint8Array([1, 2]), n = 110;
function f(x, i) {
  if (i === 0 || !n) return true;
  n--;
  return a.filter(f)[0] === 1;
}
a.filter(f)[1] === 2 && n === 0;
