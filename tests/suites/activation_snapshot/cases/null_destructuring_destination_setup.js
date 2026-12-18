let log = "",
  dest = null,
  key = {
    toString() {
      log += "k";
      return "x";
    },
  };
let it = {
  [Symbol.iterator]() {
    return this;
  },
  next() {
    log += "n";
    return {};
  },
  get return() {
    log += "r";
    throw "close";
  },
};
function* write() {
  [dest[key] = yield 1] = it;
}
let g = write();
g.next().value === 1 && log === "n";
