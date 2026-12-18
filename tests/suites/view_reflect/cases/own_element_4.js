var a = new Uint8Array(1);
a["01"] = 3;
a[9007199254740993n] = 7;
var k = Symbol();
a[k] = 4;
Reflect.get(a, "01") === 3 && Reflect.get(a, 9007199254740993n) === 7
  && Reflect.has(a, k) && a.propertyIsEnumerable(k)
  && Reflect.deleteProperty(a, k) && !Object.hasOwn(a, k);
