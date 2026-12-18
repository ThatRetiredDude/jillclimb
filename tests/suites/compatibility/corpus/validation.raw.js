// Reuse spellings, not wrappers or RegExp cursors. One-unit strings
// are immediate handles, unlike the shared multi-unit strings.
const text = '"ok"';
const raw = [JSON.rawJSON("7"), JSON.rawJSON(text), JSON.rawJSON(text)];
const source = "ab";
const patterns = ["g", "gy", "i", "mu", "sv"].map(flags => new RegExp(source, flags));
patterns[0].lastIndex = 2;
const unit = /x/;

// A revoked target stays revoked through both proxy and bound-function links.
const { proxy, revoke } = Proxy.revocable(() => 42, {});
const wrapped = new Proxy(proxy.bind(null), {});
revoke();

// Each class stamps a distinct private name onto the same object.
const receiver = {};
class Base { constructor() { return receiver; } }
const readers = [17, 25].map(value => {
    class Stamp extends Base {
        #value = value;
        static read() { return receiver.#value; }
    }
    new Stamp();
    return Stamp.read;
});
readers[0]() === 17;
