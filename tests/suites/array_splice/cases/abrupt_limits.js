let failures = 0;
const a = [7, 8, 9];
Object.defineProperty(a, "2", { configurable: false });
try {
  a.splice(0, 1);
} catch (e) {
  if (e instanceof TypeError) failures++;
}
const x = {
  length: 9007199254740991,
  get 0() {
    throw 99;
  },
};
try {
  Array.prototype.splice.call(x, 0, 0, 1);
} catch (e) {
  if (e instanceof TypeError) failures++;
}
try {
  Array.prototype.toSpliced.call(x);
} catch (e) {
  if (e instanceof RangeError) failures++;
}
const ok = Array.prototype.toSpliced.call(x, 0, Infinity, 1);
failures === 3 && a.length === 3 && a[0] === 8 && a[1] === 9
  && a[2] === 9 && ok.length === 1 && ok[0] === 1;
