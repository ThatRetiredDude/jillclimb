log === "beforecaught" && Atomics.waitAsync(a, 0, 0).async
  && Atomics.notify(a, 0) === 1;
