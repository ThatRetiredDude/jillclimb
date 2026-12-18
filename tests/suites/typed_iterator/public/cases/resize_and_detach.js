let b = new ArrayBuffer(3, { maxByteLength: 8 }), a = new Uint8Array(b, 1, 2);
let keys = a.keys();
let first = keys.next().value;
b.resize(2);
let oob = false, creation = false;
try {
  keys.next();
} catch (e) {
  oob = e instanceof TypeError;
}
try {
  a.keys();
} catch (e) {
  creation = e instanceof TypeError;
}
let borrowed = Array.prototype.keys.call(a);
b.resize(4);
let second = keys.next().value, ended = keys.next().done;
b.transfer();
let detached = false;
try {
  borrowed.next();
} catch (e) {
  detached = e instanceof TypeError;
}
first === 0 && second === 1 && ended && keys.next().done && oob && creation
  && detached;
