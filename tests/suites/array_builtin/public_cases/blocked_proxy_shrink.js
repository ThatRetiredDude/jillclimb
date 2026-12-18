"use strict";
let a = [], p = new Proxy(a, { defineProperty: Reflect.defineProperty });
Object.defineProperty(a, 4294967293, { value: 7 });
let grew = a.length === 4294967294 && Reflect.set(a, "length", "4294967295", p)
  && a.length === 4294967295;
a[4294967294] = 8;
a[4294967295] = 9;
let rejected = false;
try {
  p.length = 4294967293;
} catch (e) {
  rejected = e instanceof TypeError;
}
grew && rejected && a.length === 4294967294 && a[4294967293] === 7
  && !(4294967294 in a) && a[4294967295] === 9;
