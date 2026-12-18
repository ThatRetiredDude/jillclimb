var a = new Uint8Array(1);
Reflect.set(a, 1000000000000000000000n, 9)
  && Reflect.get(a, "1000000000000000000000") === 9 && !Reflect.has(a, "1e+21")
  && !Reflect.defineProperty(a, "-0", { value: 5 })
  && Reflect.defineProperty(a, -0, { value: 5 }) && a[0] === 5;
