const p = Promise.reject(8);
setTimeout(() => {
  p.catch(() => {});
}, 1);
throw new TypeError();
