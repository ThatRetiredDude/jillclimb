const a = Promise.withResolvers(), b = Promise.withResolvers();
const x = {}, y = {};
let all, any, states, errors;
Promise.all([a.promise, x]).then(xs => {
  all = xs;
});
Promise.any([a.promise, b.promise]).then(v => {
  any = v;
});
Promise.allSettled([a.promise, b.promise]).then(xs => {
  states = xs;
});
Promise.any([b.promise, Promise.reject(x)]).catch(e => {
  errors = e;
});
b.reject(y);
a.resolve(y);
