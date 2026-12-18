Object.defineProperty(globalThis, "testLoopCount", {
  value: 100,
  writable: true,
  configurable: true,
});
testLoopCount === 100;
