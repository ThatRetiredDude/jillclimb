var d = new DataView(a, 3), e = new DataView(b);
d.setBigUint64(4, 0x0102030405060708n);
d.setFloat64(12, -0, true);
b.grow(41);
d.setUint16(36, 0xbada);
d.byteLength === 38 && e.getBigUint64(7, true) === 0x0807060504030201n
  && Object.is(e.getFloat64(15, true), -0) && e.getUint16(39) === 0xbada;
