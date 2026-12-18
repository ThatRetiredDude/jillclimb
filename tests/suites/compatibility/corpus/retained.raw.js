// A table can still refer to an object after its proxy slots are gone.
class Ticket {
    static #count = 0;
    static get #next() { return ++this.#count; }
    static #format(n) { return "T" + n; }
    #id = Ticket.#next;
    get #label() { return Ticket.#format(this.#id); }
    toString() { return this.#label; }
}
const ticket = new Ticket(), token = Symbol();
const {proxy, revoke} = Proxy.revocable(ticket, {});
const weak = new WeakSet([token, proxy]);
const owners = new Map([[-0, ticket], [NaN, token], [1n, proxy], ["last", ticket]]);
const keys = owners.keys(), entries = owners.entries();
const first = entries.next().value;
owners.delete(NaN);
revoke();

// A cursor into the cleared list can advance again; an exhausted one cannot.
const queue = new Set([ticket, proxy]);
const pending = queue.entries();
pending.next();
queue.clear();
const exhausted = queue.values();
exhausted.next();
queue.add(token);

// Keep the zip unstarted but its inputs partway through the same row.
const labels = ["skip", "T10", "T2"];
const chars = "X🐈Y"[Symbol.iterator](), indices = labels.keys(), pairs = labels.entries();
chars.next();
indices.next();
pairs.next();
const rows = Iterator.zip([chars, indices, Iterator.concat(pairs)], {mode: "strict"});
const finished = Iterator.zip([[]], {mode: "strict"});
const order = new Intl.Collator("en", {numeric: true});
const list = new Intl.ListFormat("de");
finished.next().done && first[1] === ticket && !owners.has(NaN);
