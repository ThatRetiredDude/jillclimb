const deferred = Promise.withResolvers();
let seen = 0;
const same = Promise.try(
  (a, b, c, d, e, f) => {
    seen = a * 1e5 + b * 1e4 + c * 1e3 + d * 1e2 + e * 10 + f;
    return deferred.promise;
  },
  1,
  2,
  3,
  4,
  5,
  6,
);
same === deferred.promise && seen === 123456;
