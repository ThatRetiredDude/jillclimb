globalThis.requestAnimationFrame = globalThis.setTimeout = f =>
  Promise.resolve().then(f);
