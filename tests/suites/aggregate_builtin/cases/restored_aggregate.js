var shared = {};
var input = [shared, shared];
var error = new AggregateError(input, 7, { cause: shared });
input[1] = 3;
AggregateError = null;
