let k = 64,
  x = {
    valueOf() {
      return --k ? Uint8Array.from([x])[0] + 1 : 1;
    },
  };
try {
  Uint8Array.from([x])[0] === 64;
} catch (e) {
  false;
}
