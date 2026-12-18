const a = [2, 1];
let result = 0;
try {
  a.sort(() => {
    throw 7;
  });
} catch (e) {
  result = e + a[0];
}
result + a.sort()[0];
