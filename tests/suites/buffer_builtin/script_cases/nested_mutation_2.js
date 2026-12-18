var b = new ArrayBuffer(2, { maxByteLength: 2 }),
  n = 0,
  bad = {
    valueOf: function() {
      throw 6;
    },
  };
try {
  b.resize({
    valueOf: function() {
      b.transfer();
      return 1;
    },
  });
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  b.transfer(bad);
} catch (e) {
  if (e === 6) n++;
}
try {
  b.slice(bad);
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  (new ArrayBuffer(1)).resize(bad);
} catch (e) {
  if (e instanceof TypeError) n++;
}
n === 4;
