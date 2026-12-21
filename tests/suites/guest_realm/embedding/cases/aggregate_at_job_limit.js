let results = [];
Promise.all([Promise.resolve(1)]).then(a => {
  results[0] = a[0];
});
Promise.allSettled([Promise.reject(2)]).then(a => {
  results[1] = a[0].reason;
});
Promise.any([Promise.reject(3)]).catch(e => {
  results[2] = e.errors[0];
});
function enter(n) {
  if (n) enter(n - 1);
  else drain();
}
enter(4);
results.join() === "1,2,3";
