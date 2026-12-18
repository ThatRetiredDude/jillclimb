// Both loads precede delivery of this module's own result.
export const n = await 3;
import("plain").then(m => { if (m.n === 4) trace += "P"; });
import("missing").catch(e => { if (e instanceof SyntaxError) trace += "M"; });
