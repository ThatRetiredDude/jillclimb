// Keep a parked frame for the scan that decides whether GC may start.
(async () => {
  await new Promise(() => {});
})();
var text = "x".repeat(176000);
Promise.resolve().then(() => text.length);
