function read(x, y) {
  "use strict";
  return this.base + x + y;
}
const object = { base: 6 };
const has = Object.prototype.hasOwnProperty;
if (!has.call(object, "base")) throw 1;
read.call.call(read, object, 10, 18);
