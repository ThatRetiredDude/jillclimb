var a = new Uint8Array(1), b = new BigInt64Array(1);
Reflect.set(a, 0, "-1", b) && b[0] === -1n
  && !Reflect.set(a, 0, 1, new BigInt64Array(0)) && a[0] === 0;
