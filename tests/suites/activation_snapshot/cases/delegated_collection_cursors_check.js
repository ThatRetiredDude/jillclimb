cursor.next = () => {
  throw "lost next";
};
m.clear();
m.set(sym, it);
let second = it.next().value;
links.get(it) === cursor && second[0] === sym && second[1] === it;
