let obj = { x: 1 }, i = 0, answer;
while (i < 256) {
  obj = new Proxy(obj, {});
  i++;
}
try {
  answer = Reflect.get(obj, "x");
} catch (e) {
  answer = 2;
}
answer;
