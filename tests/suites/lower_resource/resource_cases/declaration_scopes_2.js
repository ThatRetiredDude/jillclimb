let n = 0;
switch (1) {
  case 1: {
    using r = {
      [Symbol.dispose]() {
        n = 7;
      },
    };
    break;
  }
  default:
    n = 3;
}
n;
