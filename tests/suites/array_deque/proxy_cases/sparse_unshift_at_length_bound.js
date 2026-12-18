const a = new Array(4294967295);
a[4294967294] = 99;
a[20000] = 20;
Array.prototype[10000] = 10;
let failed = false;
try {
  a.unshift(1, 2);
} catch (e) {
  failed = e instanceof RangeError;
}
failed && a.length === 4294967295 && a[0] === 1 && a[1] === 2
  && a[4294967296] === 99 && !(4294967294 in a)
  && a[20002] === 20 && !(20000 in a)
  && a[10002] === 10 && !Object.hasOwn(a, 10000);
