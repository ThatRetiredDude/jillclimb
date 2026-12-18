let trace = 0;
let constructor = (async function*() {}).constructor;
let g = constructor("try{yield 1}finally{trace=trace*10+await 2}");
async function consume() {
  for await (let x of g()) {
    trace = x;
    break;
  }
  trace = trace * 10 + 3;
}
consume();
