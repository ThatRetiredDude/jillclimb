var p = { v: 7 }, h = {};
for (var i = 0; i < 240; i++) p = new Proxy(p, h);
try {
  p.v === 7;
} catch (e) {
  false;
}
