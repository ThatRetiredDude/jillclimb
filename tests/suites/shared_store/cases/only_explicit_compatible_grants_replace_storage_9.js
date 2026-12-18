bytes[6] = 203;
b.grow(13);
b.grow(13);
fixed.length === 7 && bytes.length === 13 && bytes[6] === 203
  && bytes[7] === 0 && bytes[8] === 0 && bytes[12] === 0;
