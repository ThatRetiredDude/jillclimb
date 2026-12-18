let log = 0, d = Promise.withResolvers(), w, i = {};
i.next = function(v) {
  if (this !== i || v !== 42) throw 1;
  log = 1;
  return {
    get done() {
      log = log * 10 + 2;
      return true;
    },
    get value() {
      log = log * 10 + 3;
      return d.promise;
    },
  };
};
