let trace = 0;
function f() {
  try {
    throw 6;
  } finally {
    trace = 1;
  }
}
