let p = Promise.reject(8);
Promise.resolve().then(() => {
  p.catch(() => {});
});
