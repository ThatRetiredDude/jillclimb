const view = new DataView(new ArrayBuffer(8)),
  wide = "0X100000000000000000000000000000001";
view.setBigUint64(0, wide);
try {
  view.setBigInt64(0, wide + "0!");
  false;
} catch (e) {
  e instanceof SyntaxError && view.getBigUint64(0) === 1n;
}
