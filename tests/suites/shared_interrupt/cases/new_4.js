var left = new DataView(a), right = new DataView(b);
left.getUint32(0) === 0x01020304 && left.getUint16(4) === 0xbd06
  && left.getUint16(10) === 0x0904 && left.getUint32(12) === 0x030201bd
  && right.getUint32(0) === 0 && right.getUint32(4) === 0
  && right.getUint32(8) === 0 && right.getUint32(12) === 0
  ? left.getUint32(6)
  : -1;
