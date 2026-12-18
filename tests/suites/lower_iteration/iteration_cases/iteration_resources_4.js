function f() {
  for (using x of it) {
    try {
      return 4;
    } finally {
      log = 1;
    }
  }
}
let result = f();
log * 10 + result;
