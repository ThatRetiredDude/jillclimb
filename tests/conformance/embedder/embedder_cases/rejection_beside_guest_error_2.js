let p = Promise.reject(2);
Promise.resolve().then(() => p.catch(() => {}));
throw new TypeError();
