var a = new Int8Array([1, 2, 3]), opts = {}, n = 0;
Number.prototype.toLocaleString = function(lang, o) {
  "use strict";
  if (o !== opts || lang !== "en" || typeof this !== "number") throw 42;
  if (++n === 1) a[1] = 8;
  else a.buffer.transfer();
  return this;
};
a.toLocaleString("en", opts) === "1,8," && n === 2;
