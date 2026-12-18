const marker = {},
  target = new Proxy(function() {}, {
    get(t, k) {
      throw marker;
    },
  });
function check(C) {
  try {
    Reflect.construct(C, [256, { maxByteLength: 255 }], target);
    return false;
  } catch (e) {
    if (!(e instanceof RangeError)) throw e;
  }
  try {
    Reflect.construct(C, [0, { maxByteLength: 256 }], target);
    return false;
  } catch (e) {
    if (e !== marker) throw e;
  }
  try {
    new C(0, { maxByteLength: 256 });
    return false;
  } catch (e) {
    if (!(e instanceof RangeError)) throw e;
  }
  try {
    new C(256);
    return false;
  } catch (e) {
    return e instanceof RangeError;
  }
}
check(ArrayBuffer) && check(SharedArrayBuffer);
