let result = gen.next(), completed = here.next.call(gen);
result.done && result.value === b
  && Object.getPrototypeOf(result) === b.Object.prototype
  && completed.done && completed.value === undefined
  && Object.getPrototypeOf(completed) === Object.prototype
  && Object.getPrototypeOf(gen) === other.prototype;
