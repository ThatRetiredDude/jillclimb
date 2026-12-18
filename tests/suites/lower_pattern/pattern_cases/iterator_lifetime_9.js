let [{ [(it.next = 1, "index")]: a }, { index: b }] = it;
a + b + it.return().value.index;
