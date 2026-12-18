var a = new Int8Array(1);
a.x = 3;
var n = 0;
try {
  Object.freeze(a);
} catch (e) {
  if (e instanceof TypeError) n++;
}
if (!Object.isExtensible(a) && !Object.isFrozen(a) && !Object.isSealed(a)) n++;
a.buffer.transfer();
n === 2 && Object.seal(a) === a && Object.isSealed(a) && !Object.isFrozen(a)
  && Object.freeze(a) === a && Object.isFrozen(a) && !Reflect.set(a, "x", 2)
  && a.x === 3;
