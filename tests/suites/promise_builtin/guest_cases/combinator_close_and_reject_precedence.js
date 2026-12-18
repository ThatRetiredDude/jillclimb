(() => {
  const original = {}, closeError = {}, rejectError = {};
  const throwing = {
    get then() {
      throw original;
    },
  };
  let checked = 0;
  for (const combine of [
    Promise.all,
    Promise.allSettled,
    Promise.any,
    Promise.race,
  ]) {
    for (const input of [null, { then: 0 }, throwing]) {
      let trace = "", reason;
      function C(executor) {
        executor(() => {
          trace += "fulfilled";
        }, error => {
          trace += "reject";
          reason = error;
          throw rejectError;
        });
      }
      C.resolve = element => element;
      const source = {
        [Symbol.iterator]() {
          return this;
        },
        next() {
          if (trace) return { done: true };
          trace += "next ";
          return { value: input };
        },
        get return() {
          trace += "close ";
          throw closeError;
        },
      };
      try {
        combine.call(C, source);
        return false;
      } catch (e) {
        if (e !== rejectError) return false;
      }
      if (trace !== "next close reject") return false;
      if (
        input === throwing
          ? reason !== original
          : !(reason instanceof TypeError)
      )
        return false;
      checked++;
    }
  }
  return checked === 12;
})();
