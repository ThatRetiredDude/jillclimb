let x = 2;
try {
  throw { x: 7 };
} catch ({ x }) {
  x++;
}
x;
