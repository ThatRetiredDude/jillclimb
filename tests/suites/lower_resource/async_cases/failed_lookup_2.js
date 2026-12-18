let n = 0;
try {
  using first = {
    [Symbol.dispose]() {
      ++n;
    },
  };
  await using x = { [Symbol.asyncDispose]: null, [Symbol.dispose]: 3 };
} catch (e) {
  globalThis.result = n === 1 && e.name === "TypeError";
}
