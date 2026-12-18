
globalThis.self = globalThis;
globalThis.console = {
    log() {}, warn() {}, assert(test, message) { if (!test) throw Error(message); }
};
globalThis.performance = { now: Date.now };
globalThis.JetStream = {
    getString(s) { if (typeof s !== 'string') throw Error(); return s },
    getBinary(s) { return Uint8Array.fromHex(s) },
    preload: {
