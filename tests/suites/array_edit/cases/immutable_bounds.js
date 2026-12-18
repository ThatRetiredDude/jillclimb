let n = 0;
function mark(k) {
  return {
    valueOf() {
      n = 10 * n + k;
      return k - 1;
    },
  };
}
try {
  Array.prototype.copyWithin.call("abc", mark(1), mark(2), mark(3));
} catch (e) {
  if (e instanceof TypeError) n = 10 * n + 4;
}
let a = Array.prototype.reverse.call("a");
let b = Array.prototype.copyWithin.call("b", 1, 0);
let c = Array.prototype.fill.call("c", 7, 1);
n === 1234 && typeof a === "object" && a[0] === "a"
  && typeof b === "object" && b[0] === "b"
  && typeof c === "object" && c[0] === "c";
