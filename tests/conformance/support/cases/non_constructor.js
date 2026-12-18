try {
  new ({}).absent();
  throw 1;
} catch (e) {
  if (!(e instanceof TypeError)) throw e;
}
try {
  new Object.keys();
  throw 2;
} catch (e) {
  if (!(e instanceof TypeError)) throw e;
}
try {
  new Iterator.concat();
  throw 3;
} catch (e) {
  if (!(e instanceof TypeError)) throw e;
}
typeof Iterator.concat === "function";
