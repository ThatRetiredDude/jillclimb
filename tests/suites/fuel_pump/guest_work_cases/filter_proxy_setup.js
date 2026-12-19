var hits = 0;
var source = { keep: 42 };
for (let i = 0; i < 72; ++i) source[i] = i;
var proxy = new Proxy(source, {
  ownKeys(target) {
    ++hits;
    return Reflect.ownKeys(target);
  },
});
