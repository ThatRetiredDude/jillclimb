let observed, p = Promise.reject(11);
Promise.resolve().then(() => {
  p.catch(v => observed = v);
});
