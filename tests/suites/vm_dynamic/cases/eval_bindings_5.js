function f() {
  eval("'use strict';var x=4");
  return typeof x === "undefined";
}
f();
