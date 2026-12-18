log += "before";
if (Atomics.waitAsync(a, 0, 1).value !== "not-equal") throw "mismatch";
if (Atomics.waitAsync(a, 0, 0, 0).value !== "timed-out") throw "timeout";
try {
  Atomics.waitAsync(a, 0, 0);
} catch (error) {
  if (error instanceof RangeError) log += "caught";
}
log === "beforecaught" && Atomics.notify(a, 0) === 0;
