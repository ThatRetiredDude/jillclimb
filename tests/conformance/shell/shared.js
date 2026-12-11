// A second realm gets its own wrapper for the same bytes. The native
// service keeps only the latest wrapper eligible to publish a successor.
const $shared = new WeakMap();
let $active = null;
function setSharedObject(buffer) {
    if (buffer === null) {
        $active = null;
        return;
    }
    let entry = $shared.get(buffer);
    if (!entry) {
        if (!(buffer instanceof SharedArrayBuffer) || buffer.growable) throw new TypeError();
        $share(buffer);
        entry = { last: buffer };
        $shared.set(buffer, entry);
    }
    $active = entry;
}
function $sharedReader(global) {
    return () => {
        if (!$active) return null;
        const next = new global.SharedArrayBuffer($active.last.byteLength);
        $share($active.last, next);
        $active.last = next;
        $shared.set(next, $active);
        return next;
    };
}
globalThis.getSharedObject = $sharedReader(globalThis);
if (typeof $262 === "object") {
    const createRealm = $262.createRealm;
    $262.createRealm = function () {
        const result = createRealm();
        result.global.getSharedObject = $sharedReader(result.global);
        return result;
    };
}
