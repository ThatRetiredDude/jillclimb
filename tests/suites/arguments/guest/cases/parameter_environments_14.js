function f({ [arguments[1]]: x }) {
  let arguments;
  return x;
}
f({ p: 6 }, "p");
