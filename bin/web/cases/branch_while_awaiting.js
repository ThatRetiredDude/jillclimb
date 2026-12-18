let release;
const gate = new Promise(resolve => {
  release = resolve;
});
async function work() {
  return 40 + await gate;
}
console.log("setup");
work().then(console.log);
delete console.log;
