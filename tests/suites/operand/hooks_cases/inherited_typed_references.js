const buffer = new ArrayBuffer(2, { maxByteLength: 2 });
const view = new Uint8Array(buffer);
const child = Object.create(view);
const item = {
  valueOf() {
    throw 21;
  },
};
view[1] = 33;
Reflect.get = function() {
  throw 22;
};
Reflect.set = function() {
  throw 23;
};
const valid = child[1] === 33 && child[1n] === 33 && child["1"] === 33;
child[1n] = item;
const shadow = child[1] === item && view[1] === 33 && delete child[1n];
child["-0"] = item;
child[2n] = item;
const invalid = !("-0" in child) && !(2 in child) && child[1] === 33;
buffer.resize(1);
valid && shadow && invalid && child[1] === undefined && !(1 in child);
