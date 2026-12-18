try {
  throw {};
} catch ({ a: { x } = { x: 7 } }) {
  x;
}
