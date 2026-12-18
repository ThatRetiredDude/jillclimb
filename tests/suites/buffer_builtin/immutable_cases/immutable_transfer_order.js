var b = new ArrayBuffer(3),
  log = "",
  t = b.transferToImmutable({ valueOf: () => undefined });
var arg = {
  valueOf: function() {
    log += "i";
    return 0;
  },
};
try {
  t.transfer(arg);
} catch (e) {
  if (e instanceof TypeError) log += "t";
}
try {
  t.transferToFixedLength(arg);
} catch (e) {
  if (e instanceof TypeError) log += "f";
}
try {
  t.transferToImmutable(-1);
} catch (e) {
  if (e instanceof RangeError) log += "r";
}
try {
  t.resize(arg);
} catch (e) {
  if (e instanceof TypeError) log += "x";
}
b = new ArrayBuffer(0);
b.constructor = {};
b.constructor[Symbol.species] = function() {
  return t;
};
try {
  b.slice();
} catch (e) {
  if (e instanceof TypeError) log += "s";
}
t.immutable && !t.detached && t.byteLength === 0 && log === "itifrxs";
