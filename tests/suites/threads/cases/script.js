var count = 19;
try {
  count += pause(23);
} catch (e) {
  count = -11;
  throw e;
}
count;
