const matches = ALL_TOOLS.filter(t => /pickup|inventory/i.test(t.description));
text(matches.slice(0,4).map(t=>({name:t.name, description:t.description.slice(0,1150)})));
