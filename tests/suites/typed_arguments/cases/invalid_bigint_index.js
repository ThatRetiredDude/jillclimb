const a = new BigInt64Array([2n]);
let log = "";
const index = {
  [Symbol.toPrimitive](hint) {
    log += hint;
    return 0n;
  },
};
const value = {
  valueOf() {
    log += "value";
    return 7n;
  },
};
let rejected = false;
try {
  a.with(index, value);
} catch (e) {
  rejected = e instanceof TypeError;
}
rejected && log === "number" && a[0] === 2n;
