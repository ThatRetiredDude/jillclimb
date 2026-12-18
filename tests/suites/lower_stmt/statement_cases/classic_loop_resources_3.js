let log = 0, i = 0, a = {}, b = {};
a[Symbol.dispose] = () => log = log * 10 + 1;
b[Symbol.dispose] = () => log = log * 10 + 2;
L: for (using x = a, y = b; i < 2; i++) {
  log = log * 10 + 3;
  continue L;
}
log;
