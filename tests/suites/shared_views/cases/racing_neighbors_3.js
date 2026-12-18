new Uint16Array(a, 0, 3).join() === "127,127,127"
  && new DataView(b).getFloat64(6, true) === 127
  && new Uint8Array(b, 14, 2).toHex() === "abef";
