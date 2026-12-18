function f() {
  try {
    return 9;
  } finally {
    try {
      throw 7;
    } catch {
      return;
    }
  }
}
f();
