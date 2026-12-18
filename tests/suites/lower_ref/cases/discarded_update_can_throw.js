function f() {
  let log = 0;
  let a = {
    get x() {
      return Symbol();
    },
    set x(v) {
      log += 100;
    },
  };
  try {
    a.x++;
  } catch (e) {
    if (e instanceof TypeError) log += 1;
  }
  let b = {
    get x() {
      return "6";
    },
    set x(v) {
      throw v;
    },
  };
  try {
    for (let i = 0; i < 1; b.x++) i = 1;
  } catch (e) {
    log += e;
  } finally {
    log += 10;
  }
  return log;
}
f();
