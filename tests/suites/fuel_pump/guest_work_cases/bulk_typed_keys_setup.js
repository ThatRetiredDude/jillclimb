const n = 128;
const view = new Uint8Array(n);
const last = Symbol();
view[last] = 1;
for (let i = 0; i < n; ++i) view["k" + i] = i;
delete view.k0;
view.k0 = 42;
