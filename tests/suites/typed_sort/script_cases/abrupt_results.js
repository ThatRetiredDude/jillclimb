var a = new Int16Array([2, 1]), n = 0;
try {
  new Int16Array(0).sort(null);
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  a.sort(function() {
    return 1n;
  });
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  a.sort(function() {
    a.fill(7, 0, 1);
    throw 42;
  });
} catch (e) {
  if (e === 42) n++;
}
n === 3 && a.at(0) === 7 && a.sort().at(1) === 7;
