const first = child.next(proto);
first.done && first.value.marker === 7
  && Object.getPrototypeOf(first.value) === proto
  && first.value.pair[0] === c.value && first.value.pair[1] === Maker;
