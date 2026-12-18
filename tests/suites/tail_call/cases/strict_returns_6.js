function f(n) {
  "use strict";
  return n ? eval(n - 1) : 7;
}
globalThis.eval = f;
f(128);
