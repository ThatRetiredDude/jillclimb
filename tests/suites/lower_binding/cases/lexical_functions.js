"use strict";
let r;
switch (4) {
  case f():
    r = 8;
    break;
  default:
    function f() {
      return 4;
    }
}
r === 8;
