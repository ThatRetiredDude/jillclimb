let saved;
function D(e) {
  saved = e;
  e(null, null);
  seen = 3;
}
D.reject = Promise.reject;
try {
  D.reject();
} catch (e) {
  seen = seen * 10 + 1;
}
try {
  saved();
} catch (e) {
  seen = seen * 10 + 2;
}
seen;
