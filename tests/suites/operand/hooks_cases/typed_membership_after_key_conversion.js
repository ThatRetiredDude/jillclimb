const buffer = new ArrayBuffer(0, { maxByteLength: 2 });
const view = new Uint8Array(buffer);
const child = Object.create(view);
let steps = 0;
const grow = {
  toString() {
    ++steps;
    buffer.resize(2);
    return 1n;
  },
};
const detach = {
  toString() {
    ++steps;
    buffer.transfer();
    return -0;
  },
};
Uint8Array.prototype[0] = 7;
Uint8Array.prototype["-0"] = 8;
Uint8Array.prototype["01"] = 9;
Reflect.has = function() {
  throw 17;
};
!(0 in child) && (grow in child) && ((-0) in view) && !("-0" in child)
  && ("01" in child) && !(detach in view) && !(1n in child)
  && ("01" in child) && steps === 2;
