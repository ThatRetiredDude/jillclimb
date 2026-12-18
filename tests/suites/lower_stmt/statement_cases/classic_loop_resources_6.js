let n = 0, r = {};
r[Symbol.dispose] = () => n++;
function f() {
  for (using x = r;;) return n;
}
let result = f();
n - result;
