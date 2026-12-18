function target(n) {
  return n;
}
let p = target;
const handler = {};
for (let i = 0; i < 256; i++) p = new Proxy(p, handler);
let result;
try {
  result = p(7);
} catch (e) {
  result = 8;
}
result;
