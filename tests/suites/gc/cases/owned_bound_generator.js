(function() {
  function* sequence() {
    yield 21;
    return 42;
  }
  function read(first, second) {
    if (first !== this || second !== this) return -1;
    return this.cursor.next().value;
  }
  const receiver = { cursor: sequence() };
  return read.bind(receiver, receiver).bind(null, receiver);
})();
