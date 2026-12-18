Promise.resolve().then(() => {
  throw 1;
});
throw new TypeError();
