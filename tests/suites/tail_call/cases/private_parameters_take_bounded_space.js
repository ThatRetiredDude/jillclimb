"use strict";
let calls = 0;
function f(n, v) {
  var next = n - 1;
  if (!n) return v + calls;
  calls = calls + 1;
  return g(next, v + 1);
}
const g = (n, v) => n ? f(n - 1, v + 1) : v + calls;
f;
