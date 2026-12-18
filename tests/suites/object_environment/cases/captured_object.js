let x = 4, o = { x: 7 }, f;
with (o) f = () => ++x;
f();
