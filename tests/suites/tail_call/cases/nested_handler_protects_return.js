"use strict";
function tail(n) {
  if (n) return tail(n - 1);
  throw 31;
}
function caller() {
  try {
    try {
      throw 1;
    } catch {
      return tail(16);
    }
  } catch (e) {
    return e + 1;
  }
}
caller();
