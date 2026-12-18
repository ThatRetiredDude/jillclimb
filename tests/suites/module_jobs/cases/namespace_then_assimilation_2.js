let received, trace = "";
import("\ud800").then(v => {
  trace += "D";
  received = v;
});
