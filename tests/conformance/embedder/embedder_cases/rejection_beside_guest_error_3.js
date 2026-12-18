Promise.resolve().then(() => print("Test262:AsyncTestFailure:assertion"));
throw new TypeError();
