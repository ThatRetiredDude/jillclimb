var a = new Uint8Array(1);
Reflect.defineProperty(a, 9007199254740993n, { value: 7 })
  && !Reflect.defineProperty(a, 9007199254740992n, { value: 7 })
  && Reflect.get(a, "9007199254740993") === 7
  && !Reflect.has(a, 9007199254740992n);
