let result = moved.disposeAsync();
if (result instanceof owner.Promise) result.then(() => log += "!");
