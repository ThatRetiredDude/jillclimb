let n = 0,
  p = new Proxy([1, 2], {
    has() {
      throw 3;
    },
    set() {
      n++;
      return true;
    },
  });
try {
  Array.prototype.copyWithin.call(p, 1, 0);
  false;
} catch (e) {
  n === 0 && e === 3;
}
