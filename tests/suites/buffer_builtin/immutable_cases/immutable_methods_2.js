var p = ArrayBuffer.prototype,
  get = Object.getOwnPropertyDescriptor(p, "immutable");
var b = new SharedArrayBuffer(0), n = 0;
try {
  get.get.call(b);
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  p.sliceToImmutable.call(b);
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  p.transferToImmutable.call(b);
} catch (e) {
  if (e instanceof TypeError) n++;
}
n === 3 && get.set === undefined && get.get.length === 0
  && p.sliceToImmutable.length === 2 && p.transferToImmutable.length === 0
  && !new ArrayBuffer(0).immutable;
