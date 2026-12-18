let typed = false;
const second = alias.next();
try {
  h.return();
} catch (e) {
  typed = e instanceof TypeError;
}
reads === 1 && n === 2 && h === alias && second.value.item === 2 && typed
  && h.next().done && c.next().done;
