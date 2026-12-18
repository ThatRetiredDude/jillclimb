Array.isArray(all) && all.length === 2 && all[0] === y && all[1] === x
  && any === y && Array.isArray(states) && states.length === 2
  && states[0].status === "fulfilled" && states[0].value === y
  && states[1].status === "rejected" && states[1].reason === y
  && Object.getPrototypeOf(errors) === AggregateError.prototype
  && Array.isArray(errors.errors) && errors.errors.length === 2
  && errors.errors[0] === y && errors.errors[1] === x;
