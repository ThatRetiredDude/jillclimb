var a = new Uint8Array(1), n = 0;
try {
  Object.defineProperty(a, 1, {
    get value() {
      n++;
      return 7;
    },
  });
} catch (e) {
  if (e instanceof TypeError) n++;
}
n === 2;
