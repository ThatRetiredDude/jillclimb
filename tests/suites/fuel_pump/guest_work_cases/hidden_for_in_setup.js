const o = Object.create({ name127: 0, visible: 1 });
for (let i = 0; i < 128; i++)
  Object.defineProperty(o, "name" + i, { value: i });
