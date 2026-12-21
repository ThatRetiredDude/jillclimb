// Deleting the last mapped index joins both runs. Recreating it must leave it detached.
const args = saved.args;
const before = Object.keys(args).join();
args[2] = 42;
delete args[2];
args[2] = 99;
before === "2" && args[2] === 99 && saved.read().join() === "1,2,42,4,5";
