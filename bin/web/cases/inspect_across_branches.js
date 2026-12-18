let release;
const gate = new Promise(r => release = r);
async function work() {
  return 40 + await gate;
}
var answer;
void work().then(n => answer = n);
