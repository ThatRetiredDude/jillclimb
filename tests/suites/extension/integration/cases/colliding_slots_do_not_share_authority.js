if ("leak" in api || api.read(42) !== 42) throw 1;
api.read;
