let calls = 0;
{
  using cleanup = {
    [Symbol.dispose]() {
      calls++;
    },
  };
  using nested = { [Symbol.dispose]: checkpoint };
  import("dep");
  Promise.resolve().then(() => {
    calls += 10;
  });
}
calls;
