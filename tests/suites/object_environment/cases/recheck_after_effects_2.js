let x = 2, o = { x: 1 }, f;
with (o)
  f = function() {
    "use strict";
    x = (delete o.x, 3);
  };
try {
  f();
  false;
} catch (e) {
  e instanceof ReferenceError && x === 2 && !("x" in o);
}
