const target = globalThis, marker = Symbol("first"), conflict = 23;
target.first = 1;
target[marker] = 2;
target.last = 3;
