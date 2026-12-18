const test = RegExp.prototype.test;
const symbol = Symbol();
let reads = 0;
const rx = {
  get exec() {
    ++reads;
    return function(s) {
      return this === rx && s === "1" ? {} : null;
    };
  },
};
const hit = test.call(rx, 1);
let threw = false;
try {
  test.call(rx, symbol);
} catch (e) {
  threw = e instanceof TypeError;
}
hit && threw && reads === 1;
