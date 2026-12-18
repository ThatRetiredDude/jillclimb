function g(r = 10) {
  {
    function f() {
      "use strict";
      return r;
    }
  }
  return f();
}
g() === 10;
