"use strict";
async function f(n) {
  return n && f(n - 1);
}
f(128);
