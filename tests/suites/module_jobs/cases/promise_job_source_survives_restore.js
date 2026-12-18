Promise.resolve("globalThis.read = () => import('dep')").then(eval);
