const old = x.mem.buffer;
const previous = x.mem.grow(1);
old.detached && previous === 1 && x.size() === 2;
