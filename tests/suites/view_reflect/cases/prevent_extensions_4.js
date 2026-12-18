var a = new Uint8Array(2);
a.buffer.transfer();
Reflect.preventExtensions(a) && !Object.hasOwn(a, 0)
  && !Reflect.set(a, "extra", 1);
