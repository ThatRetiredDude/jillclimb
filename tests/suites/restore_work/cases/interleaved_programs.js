a.every((it, i) => it.next(42).value === (i % 2 ? 3 : 42));
