var b = new ArrayBuffer(1, { maxByteLength: 2 });
var fixed = new Uint8Array(b, 0, 1), tracking = new Uint8Array(b);
var threw = false;
try {
  Object.preventExtensions(fixed);
} catch (e) {
  threw = e instanceof TypeError;
}
threw && !Reflect.preventExtensions(tracking) && Reflect.isExtensible(fixed)
  && Reflect.isExtensible(tracking);
