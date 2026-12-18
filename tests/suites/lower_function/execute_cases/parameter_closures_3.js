const f = (x = 2, get = () => x) => x + get();
f();
