(n => {
  if (n === 2) {
    Promise.reject(6);
    throw 7;
  }
  return n;
});
