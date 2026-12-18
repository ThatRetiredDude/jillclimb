var b = new SharedArrayBuffer(1, { maxByteLength: 3 });
var fixed = new Uint8Array(b, 0, 1), tracking = new Uint8Array(b);
var ok = Reflect.preventExtensions(fixed);
b.grow(2);
ok && !Reflect.isExtensible(fixed) && !Reflect.preventExtensions(tracking)
  && fixed.length === 1 && tracking.length === 2;
