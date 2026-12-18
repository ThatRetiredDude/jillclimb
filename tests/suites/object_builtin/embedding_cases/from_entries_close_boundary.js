function failsAt(stage) {
  let reason = {}, closed = 0, steps = 0;
  function visit(name) {
    if (name === stage) throw reason;
  }
  let entry = {
    get 0() {
      visit("key");
      return {
        toString() {
          visit("convert");
        },
      };
    },
    get 1() {
      visit("item");
      return 1;
    },
  };
  let iter = {
    [Symbol.iterator]() {
      return this;
    },
    get next() {
      visit("lookup");
      return function() {
        if (++steps > 1) return { done: true };
        visit("step");
        return {
          get done() {
            visit("done");
            return false;
          },
          get value() {
            visit("value");
            return entry;
          },
        };
      };
    },
    get return() {
      closed++;
      throw 42;
    },
  };
  try {
    Object.fromEntries(iter);
  } catch (e) {
    if (e === reason) return closed;
  }
}
failsAt("lookup") === 0 && failsAt("step") === 0
  && failsAt("done") === 0 && failsAt("value") === 0
  && failsAt("key") === 1 && failsAt("item") === 1 && failsAt("convert") === 1;
