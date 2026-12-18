(n => {
  if (n === 2) {
    Promise.reject(1);
    throw 1;
  }
  return 0;
});
