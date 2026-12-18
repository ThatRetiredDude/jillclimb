let buf = new ArrayBuffer(16);
let view = new DataView(buf);
view.setBigInt64(0, -123456789123n);
view.getBigInt64(0) === -123456789123n;
