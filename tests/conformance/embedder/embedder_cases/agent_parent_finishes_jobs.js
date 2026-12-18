setTimeout(() => {
  Promise.reject(9);
}, 1);
throw new TypeError();
