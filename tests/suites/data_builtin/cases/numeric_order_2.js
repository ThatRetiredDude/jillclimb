var d = new DataView(new ArrayBuffer(9));
d.setBigInt64(
  { valueOf: () => 1 },
  { valueOf: () => "-18446744073709551617" },
  true,
);
d.getBigInt64(1, true) === -1n && d.getBigUint64(1) === 18446744073709551615n;
