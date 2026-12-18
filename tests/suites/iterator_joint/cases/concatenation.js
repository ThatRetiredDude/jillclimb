let log = "";
function item(n) {
  const o = {
    get [Symbol.iterator]() {
      log += n;
      return function() {
        if (this !== o || arguments.length) throw 1;
        log += "o";
        return {
          next() {
            return { value: n };
          },
          return() {
            log += "c";
            return {};
          },
        };
      };
    },
  };
  return o;
}
const a = item("a"), b = item("b");
const h = Iterator.concat([], a, b);
if (log !== "ab") throw 2;
delete a[Symbol.iterator];
const first = h.next(7);
const end = h.return(99);
log === "aboc" && first.value === "a" && !first.done
  && end.value === undefined && end.done && h.next().done
  && h[Symbol.toStringTag] === "Iterator Helper" && h[Symbol.iterator]() === h;
