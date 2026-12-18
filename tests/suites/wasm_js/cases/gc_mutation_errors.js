return rejected(() => value.x = 1) && rejected(() => delete value.x);
