var b = new BigUint64Array([2n]);
b.map(function(v) {
  return {
    valueOf() {
      return -v;
    },
  };
})[0] === 18446744073709551614n;
