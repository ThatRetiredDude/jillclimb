const receiver = {}, symbol = Symbol();
let keyName = "early", trace = "";
const key = {
  [Symbol.toPrimitive](hint) {
    trace += hint;
    return keyName;
  },
};
const home = {
  __proto__: null,
  *assign() {
    [super[yield 1] = yield 2] = [undefined];
  },
};
const g = home.assign.call(receiver);
const first = g.next();
