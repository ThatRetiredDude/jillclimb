// The default captures the live export after the dependency finishes.
import {value} from "leaf";
globalThis.gate = Promise.withResolvers();
async function add(n = value) {
    globalThis.seen = n;
    return n + await gate.promise;
}
globalThis.answer = await add();
