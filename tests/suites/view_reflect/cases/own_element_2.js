var a = new BigInt64Array(1);
a[0] = -4n;
Reflect.getOwnPropertyDescriptor(a, 0).value === -4n
  && Object.getOwnPropertyDescriptor(new BigUint64Array(a.buffer), 0).value
    === 18446744073709551612n;
