var a = new Uint8Array(1);
Object.preventExtensions(a) === a && !Object.isExtensible(a)
  && Reflect.preventExtensions(a) && Reflect.set(a, 0, 9) && a[0] === 9
  && !Reflect.set(a, "name", 7);
