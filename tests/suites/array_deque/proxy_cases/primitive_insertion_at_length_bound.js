const p = Number.prototype, n = 9007199254740991;
p.length = n;
Object.defineProperty(p, n - 1, {
  get() {
    throw 1;
  },
});
Object.defineProperty(p, n, {
  set(v) {
    throw 2;
  },
});
function rejected(f) {
  try {
    f.call(7, 9);
    return false;
  } catch (e) {
    return e instanceof TypeError;
  }
}
rejected(Array.prototype.push) && rejected(Array.prototype.unshift)
  && Array.prototype.push.call(7) === n;
