const items = [0, 1, 2], alias = items, tag = Symbol();
items.a = 10;
items[4294967295] = 20;
items[tag] = 30;
delete items[1];
items[1] = 4;
items.length = 1;
items.length === 1 && !("1" in alias) && !("2" in alias);
