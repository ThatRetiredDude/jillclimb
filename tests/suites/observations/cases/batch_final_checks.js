(n => {
  if (n === 2) Promise.reject(7);
  return n;
});
