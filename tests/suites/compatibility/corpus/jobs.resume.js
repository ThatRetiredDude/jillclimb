// The two allSettled callbacks share one already-called flag. Reusing the
// fulfillment callback after a rejection must not overwrite the saved result.
secondAttempt(99);
items[1] = 40;
gate.resolve(2);
failure.reject(7n);
globalThis.check = () =>
  trace === "abc3" && original === token
  && values.length === 2 && values[0] === 2 && values[1] === token
  && errors instanceof AggregateError && errors.errors.length === 2
  && errors.errors[0] === 7n && errors.errors[1] === token
  && states.length === 3
  && states[0].status === "fulfilled" && states[0].value === token
  && states[1].status === "rejected" && states[1].reason === token
  && states[2].status === "fulfilled" && states[2].value === 2
  && executing === "nrt" && draining === "rnt" && entered === 1 && closed === 1
  && indexed.join() === "3,42" && iterated[0] === 2 && iterated[1] === token
  && cleanup === "as" && suppressed instanceof SuppressedError
  && suppressed.error === token && suppressed.suppressed === 13n;
trace === "abc3" && !states && !values && !errors && !original
  && executing === "" && draining === "" && cleanup === "a";
