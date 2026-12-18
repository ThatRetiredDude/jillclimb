"use strict";
function f(n) {
  if (n) return f(n - 1);
  using r = null;
  return f(0);
}
