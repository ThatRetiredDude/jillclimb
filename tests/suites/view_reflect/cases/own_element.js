var a = new Uint8Array(2);
a[0] = 257;
var d = Object.getOwnPropertyDescriptor(a, -0);
d.value === 1 && d.writable && d.configurable && d.enumerable
  && Object.hasOwn(a, 0n) && a.hasOwnProperty(1) && a.propertyIsEnumerable(0)
  && !Reflect.deleteProperty(a, 0);
