let stale = false, refused = false;
try {
  stale = call(second, 0) === first;
} catch (error) {
  refused = error === null;
}
stale ? -1 : refused && call(second, 0) === second ? 1 : 0;
