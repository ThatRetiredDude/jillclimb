var n = 96,
  a = {
    length: 2,
    get 1() {
      let k = --n;
      if (k === 0) return 1;
      let child = Array.prototype.with.call(a, 0, k);
      if (child[0] !== k) throw k;
      return child[1] + 1;
    },
  };
try {
  let r = Array.prototype.with.call(a, 0, 96);
  r[0] === 96 && r[1] === 96 && n === 0;
} catch (e) {
  false;
}
