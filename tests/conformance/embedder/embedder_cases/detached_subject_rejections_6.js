var p = Promise.reject(5);
Promise.resolve().then(() => p.catch(() => {}));
