let got;
try {
  throw { x: 4 };
} catch ({ x }) {
  eval("function x(){return x}");
  got = x;
}
got === 4 && x() === 4 && delete x;
