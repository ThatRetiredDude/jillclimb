const join = String.raw.bind(null), symbol = Symbol();
let reads = 0, caught = false;
const raw = {
  length: 2,
  0: "[",
  get 1() {
    reads++;
    return "]";
  },
};
try {
  join({ raw }, symbol);
} catch (e) {
  caught = e instanceof TypeError;
}
const part = {
  toString() {
    return Reflect.apply(String.raw, null, [
      { raw: "\ud800\udc00" },
      0,
      symbol,
    ]);
  },
};
caught && join({ raw }, part) === "[\ud8000\udc00]" && reads === 1;
