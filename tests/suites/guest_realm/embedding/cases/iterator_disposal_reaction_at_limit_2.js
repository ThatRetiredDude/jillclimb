function outer() {
  inner();
}
function inner() {
  drain();
}
try {
  outer();
  true;
} catch (e) {
  e;
}
