let x = 11, object = { x: 7 }, make;
with (object) {
  make = function*() {
    "use strict";
    x += yield 2;
    return x;
  };
}
let a = make(), b = make();
a.next().value === 2 && b.next().value === 2;
