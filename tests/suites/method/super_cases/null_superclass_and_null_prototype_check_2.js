let child = new Child(), later = new Later(), rejected = false;
try {
  new Empty();
} catch (e) {
  rejected = e instanceof TypeError;
}
rejected && parent(child) === Child.prototype && child.target === Child
  && child.value === undefined && later.target === Later && later.read() === 23;
