let p = Promise.reject(reason);
Promise.resolve().then(() => p.catch(() => {}));
await 0;
throw reason;
