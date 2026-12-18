let w, log = 0;
let i = {
  get throw() {
    log = 1;
    return null;
  },
  get return() {
    log = log * 10 + 2;
    return function() {
      if (this === i && arguments.length === 0) log = log * 10 + 3;
      return {
        get then() {
          log = log * 10 + 4;
          throw 9;
        },
      };
    };
  },
};
