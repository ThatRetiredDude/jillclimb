let done;
Promise.resolve(3).then(n => {
  done = new ArrayBuffer(n);
});
