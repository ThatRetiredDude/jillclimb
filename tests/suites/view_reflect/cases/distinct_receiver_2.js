var a = new Uint8Array(1), b = [];
a[0] = 5;
Reflect.get(a, 0, undefined) === 5 && !Reflect.set(a, 0, 9, undefined)
  && Reflect.set(a, 0, 9, b) && b.length === 1 && b[0] === 9 && a[0] === 5;
