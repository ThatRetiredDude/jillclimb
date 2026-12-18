let text = "", prefix = "", lookup = {};
for (let i = 0; i < 16; ++i) {
  text += String.fromCodePoint(65536 + i, 0xdfff, 0).repeat(32);
  if (i === 7) prefix = text;
}
lookup[prefix] = text;
