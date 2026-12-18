function f() {
  "use strict";
  eval("var x=4");
  return typeof x === "undefined";
}
f();
