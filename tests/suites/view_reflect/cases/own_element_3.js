var a = new Uint8Array(0);
Uint8Array.prototype[0] = 99;
!Reflect.has(a, 0) && Reflect.get(a, 0, {}) === undefined
  && Reflect.deleteProperty(a, 0)
  && Reflect.getOwnPropertyDescriptor(a, 0) === undefined
  && !Object.hasOwn(a, "-0");
