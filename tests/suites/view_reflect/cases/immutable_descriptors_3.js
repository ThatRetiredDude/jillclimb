var b = new BigInt64Array([-1n]).buffer.transferToImmutable();
var s = new BigInt64Array(b),
  u = new BigUint64Array(b),
  max = 18446744073709551615n;
Reflect.defineProperty(s, 0, { value: -1n })
  && !Reflect.defineProperty(s, 0, { value: max })
  && Reflect.defineProperty(u, 0, { value: max })
  && !Reflect.defineProperty(u, 0, { value: -1n })
  && Reflect.getOwnPropertyDescriptor(u, 0).value === max
  && !Reflect.deleteProperty(s, 0);
