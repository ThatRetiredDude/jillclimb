let got;
try {
  throw 4;
} catch (x) {
  eval("{function x(){return 8}}");
  got = x;
}
got === 4 && x() === 8 && delete x;
