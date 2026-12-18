let n = 0,
  p = new Proxy([1, 2], {
    set() {
      n++;
      return false;
    },
  });
try {
  Array.prototype.reverse.call(p);
  false;
} catch (e) {
  n === 1 && e instanceof TypeError;
}
