let ok = false;
i.next = null;
Promise.resolve = () => {
  throw 2;
};
w.next(42).then(x => {
  ok = x.done && x.value === 43;
});
log;
