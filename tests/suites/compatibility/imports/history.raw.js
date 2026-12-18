// The cached failure belongs to this referrer and its exact import attributes.
globalThis.marker = {};
globalThis.hits = 0;
const errors = [];
function again() {
    import("cached", {with: {type: "json"}}).catch(e => errors.push(e));
}
again();
