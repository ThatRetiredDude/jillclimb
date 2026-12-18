(() => {
  const it = Iterator.from({
    next() {
      return { value: 1, done: false };
    },
  });
  const proto = Object.getPrototypeOf(it);
  return typeof proto.next === "function" && typeof proto.return === "function"
    && proto.next.call(it).value === 1 && proto.return.call(it).done === true;
})();
