"use strict";
function f(n) {
  if (n) return f(n - 1);
  throw 7;
}
try {
  f(128);
} catch (x) {
  x;
}
