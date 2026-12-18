"use strict";
let exits = 0;
const last = (function f(n) {
  if (n < 0) {
    ++exits;
    return n;
  }
  for (let k = 3;;) return f(n - k);
})(299998);
last === -2 && exits === 1;
