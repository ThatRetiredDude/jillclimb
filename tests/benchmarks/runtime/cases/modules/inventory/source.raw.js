const hits=ALL_TOOLS.filter(t=>/stock|inventory|pickup/i.test(t.description));
text(hits.map(t=>t.name).sort().slice(0,35));
