globalThis.n = 0;
Promise.resolve().then(() => n++);
new Promise(() => {});
