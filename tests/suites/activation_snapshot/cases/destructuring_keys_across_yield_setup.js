let first = Symbol("key"), second = Symbol("key"), name = first, log = "";
let key = {
  [Symbol.toPrimitive](hint) {
    log += hint;
    return name;
  },
};
let src = {
  get [first]() {
    log += "v";
  },
  [second]: 2,
};
let dest = {}, old = dest, rest;
function* write() {
  ({ [key]: dest[key] = yield 5, ...rest } = src);
}
let g = write();
g.next().value === 5 && log === "stringv";
