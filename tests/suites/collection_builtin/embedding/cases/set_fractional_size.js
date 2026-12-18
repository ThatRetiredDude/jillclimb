let a = new Set([1]),
  b = {
    size: -0.5,
    has() {
      throw "has";
    },
    keys() {},
  };
let small = a.isSubsetOf(b), rejected = false;
b.size = -1;
try {
  a.isSubsetOf(b);
} catch (e) {
  rejected = e instanceof RangeError;
}
small === false && rejected;
