let log = "", count = 0, fail = false, dest = {}, caught;
let it = {
  [Symbol.iterator]() {
    return this;
  },
  get next() {
    let id = ++count;
    log += id;
    return function() {
      if (id === 1) return { value: this };
      log += "n";
      return {
        get value() {
          if (fail) throw "read";
          return 7;
        },
      };
    };
  },
};
function* assign() {
  [[dest[yield 2]]] = it;
}
let g = assign();
g.next().value === 2 && log === "12";
