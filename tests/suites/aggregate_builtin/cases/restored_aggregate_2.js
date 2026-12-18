Error.isError(error) && error.toString() === "AggregateError: 7"
  && error.errors !== input && error.errors[1] === error.cause
  && error.cause === shared && error.errors[0] === shared;
