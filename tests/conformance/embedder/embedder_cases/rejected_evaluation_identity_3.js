await 0;
Promise.resolve().then(() => {
  throw reason;
});
throw reason;
