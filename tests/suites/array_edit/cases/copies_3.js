let n = 0,
  o = {
    length: 2,
    get 0() {
      return ++n;
    },
    get 1() {
      return ++n;
    },
  };
let a = Array.prototype.toReversed.call(o);
a[0] === 1 && a[1] === 2 && n === 2;
