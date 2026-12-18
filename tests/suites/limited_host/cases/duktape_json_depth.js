JSON.parse("{\"v\":1}", (k, v) => k === "v" ? 42 : v).v;
