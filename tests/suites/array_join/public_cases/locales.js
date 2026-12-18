let n = 0;
let e = {
  get toLocaleString() {
    return f;
  },
};
function f(a, b) {
  n = this === e && arguments.length === 2 ? a * b : 0;
  return null;
}
[e, null].toLocaleString(3, 4) === "null," && n === 12;
