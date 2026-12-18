const n = -18446744073709551617n;
const text = "-18446744073709551617";
const source = JSON.parse(n, (k, v, c) => c.source);
if (JSON.parse(n) !== JSON.parse(text)) throw 1;
if (source !== text) throw 2;
const raw = JSON.rawJSON({ toString: () => n });
JSON.isRawJSON(raw) && raw.rawJSON === text && JSON.stringify(raw) === text;
