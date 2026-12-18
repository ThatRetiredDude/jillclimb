var b = new ArrayBuffer(2), d = new ArrayBuffer(2);
d.transfer();
var caught = 0, c = {};
b.constructor = c;
function reject(x) {
  c[Symbol.species] = x;
  try {
    b.slice();
  } catch (e) {
    if (e instanceof TypeError) caught++;
  }
}
reject(function() {
  return b;
});
reject(function() {
  return d;
});
reject(function() {
  return new ArrayBuffer(1);
});
reject(function() {
  return new SharedArrayBuffer(2);
});
reject(function() {
  return {};
});
reject(() => {
  throw 7;
});
reject(8);
reject(function() {
  b.transfer();
  return new ArrayBuffer(2);
});
caught === 8;
