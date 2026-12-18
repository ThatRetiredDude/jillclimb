var trace = 0, waiting = Atomics.waitAsync(a, 0, 0).value;
waiting.then(() => {
  trace = trace * 10 + 3;
});
Promise.resolve().then(() => {
  trace = 1;
});
import("dep").then(m => {
  trace = trace * 10 + m.digit;
});
waiting;
