let w,
  trace = "",
  i = {
    next() {
      trace += "n";
      return 7;
    },
    get throw() {
      trace += "t";
      return {};
    },
    get return() {
      trace += "r";
      return 1;
    },
  };
