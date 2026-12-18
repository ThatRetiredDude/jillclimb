let tdz;
try {
  try {
    throw {};
  } catch ({ x = eval("var x=2") }) {}
} catch (e) {
  tdz = e instanceof ReferenceError;
}
tdz && x === undefined && delete x;
