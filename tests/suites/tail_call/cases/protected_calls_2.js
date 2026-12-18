"use strict";
function f(n) {
  return n && 1 + f(n - 1);
}
f(128);
