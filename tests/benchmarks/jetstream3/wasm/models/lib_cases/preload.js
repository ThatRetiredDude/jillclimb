globalThis.self = globalThis;
globalThis.console = { log() {}, warn() {}, error() {}, debug() {}, info() {} };
const timeOrigin = Date.now();
globalThis.performance = {
  timeOrigin,
  now() {
    return Date.now() - timeOrigin;
  },
};
function print() {}
var Module = {};
const JetStream = { getBinary: benchmarkBytes, preload: {}, resources: {} };
