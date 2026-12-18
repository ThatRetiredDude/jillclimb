let trace = "", marker = {};
let spec = {
  toString() {
    throw 12;
  },
};
function fail() {
  throw marker;
}
if (false) import.source("unused");
false && import.defer("unused");
try {
  import.source(fail());
} catch (e) {
  if (e === marker) trace += "a";
}
try {
  import.defer(fail(), trace = "unexpected");
} catch (e) {
  if (e === marker) trace += "b";
}
try {
  import.defer(spec, fail());
} catch (e) {
  if (e === marker) trace += "c";
}
try {
  import.source(absentName);
} catch (e) {
  if (e instanceof ReferenceError) trace += "d";
}
trace === "abcd";
