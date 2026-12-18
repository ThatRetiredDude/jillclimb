// The wrapper remains callable. The private host operation must not run.
if (typeof service !== "undefined" || typeof held !== "function") throw 1;
try {
  held();
  false;
} catch (error) {
  error instanceof TypeError;
}
