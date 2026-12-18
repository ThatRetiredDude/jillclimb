try {
  throw 0;
} catch {
  eval("var x=3");
}
x === 3 && delete x;
