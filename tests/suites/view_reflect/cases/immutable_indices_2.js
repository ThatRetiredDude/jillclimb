var a = new Uint8Array(new ArrayBuffer(0).transferToImmutable());
var o = Object.create(a),
  value = {
    valueOf() {
      throw 1;
    },
  },
  n = 0;
function set(obj, key) {
  "use strict";
  try {
    obj[key] = value;
  } catch (e) {
    if (e instanceof TypeError) n++;
  }
}
set(a, 0);
set(a, "-0");
set(o, "-0");
set(o, 1);
set(o, NaN);
o[-1] = value;
n === 5 && !Object.hasOwn(o, "-1");
