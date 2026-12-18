function f(n) {
  "use strict";
  return this + n;
}
let b = f.bind(3, 4);
for (let i = 0; i < 256; i++) b = b.bind(42);
b();
