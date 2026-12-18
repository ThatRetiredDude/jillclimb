const second = plain.next(null);
second.done && Object.getPrototypeOf(second.value) === null
  && second.value.pair[0] === receiver && second.value.pair[1] === undefined;
