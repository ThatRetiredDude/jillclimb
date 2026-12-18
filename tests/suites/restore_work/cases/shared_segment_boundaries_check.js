cursors.every((it, i) => it.next().value.segment === (i % 2 ? "b" : "c"));
