let p = Promise.reject(4);
Promise.resolve().then(() => p.catch(() => {}));
export const value = 1;
