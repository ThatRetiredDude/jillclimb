globalThis.events = [];
((p) => p.catch(() => events.push("deny")));
