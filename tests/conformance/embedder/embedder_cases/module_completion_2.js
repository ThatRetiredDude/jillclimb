print("Test262:AsyncTestFailure:bad");
await 42;
throw new RangeError();
