let trace = 0, values;
const x = {}, a = Promise.withResolvers(), b = Promise.withResolvers();
Promise.allSettled([a.promise, b.promise]).finally(() => {
  trace = 1;
  return 9;
}).then(xs => {
  values = xs;
  trace = 10 * trace + 2;
});
b.reject(x);
a.resolve(x);
