let arrow = () => {
    throw 1;
  },
  target = {
    set length(n) {
      this.count = n;
    },
  };
let a = Array.of.call(arrow.bind(null), 3, 4);
let b = Array.from.call(arrow, [7]);
function C(name, length) {
  target[name] = length;
  return target;
}
let c = Array.of.call(C.bind(null, "n"), 11, 12);
Array.isArray(a) && a.length === 2 && a[1] === 4 && Array.isArray(b)
  && b[0] === 7
  && c === target && c.n === 2 && c[0] === 11 && c[1] === 12 && c.count === 2;
