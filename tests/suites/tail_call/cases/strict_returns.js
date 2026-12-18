"use strict";
function f(n) {
  return n ? f(n - 1) : 7;
}
f(128);
