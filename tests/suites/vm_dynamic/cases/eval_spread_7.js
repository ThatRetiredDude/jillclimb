function f() {
  "use strict";
  eval(...["var q=7"]);
  return typeof q === "undefined";
}
f();
