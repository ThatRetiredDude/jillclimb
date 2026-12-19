try {
  if (e.test() !== 0 || calls !== 1 || iterated !== 1 || converted !== 1)
    throw 1;
} catch (reason) {
  if (reason !== null || calls !== 0 || iterated !== 0 || converted !== 0)
    throw reason;
}
calls + 1;
