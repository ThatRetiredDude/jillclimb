let rejected = false;
try {
  weak.set(registered, blank);
} catch (e) {
  rejected = e instanceof TypeError;
}
rejected && !weak.has(registered) && known === Symbol.iterator
  && local.description === known.description
  && Symbol.keyFor(known) === undefined && Symbol.keyFor(local) === undefined
  && Symbol.keyFor(registered) === known.description
  && registered === Symbol.for(local.description)
  && weak.get(known) === absent && absent.description === undefined
  && weak.get(local) === empty && empty.description === ""
  && Symbol.keyFor(empty) === undefined && Symbol.keyFor(blank) === ""
  && blank === Symbol.for(empty.description);
