let n = 0,
  p = new Proxy([1, ,], {
    deleteProperty() {
      throw 9;
    },
    set() {
      n++;
      return true;
    },
  });
try {
  Array.prototype.reverse.call(p);
  false;
} catch (e) {
  n === 0 && e === 9;
}
