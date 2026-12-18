let log = "";
function source(n) {
  return Iterator.prototype.map.call({
    next() {
      return { value: n };
    },
    return() {
      log += n;
      return {};
    },
  }, x => x);
}
const a = source(1), b = source(2);
const c = Iterator.concat(a, b), z = Iterator.zip([c, b]);
const one = z.map(x => x[0] + x[1]).take(1);
a.next === z.next && one.return === c.return && one.next().value === 3
  && one.next().done && z.next().done && c.next().done && log === "21";
