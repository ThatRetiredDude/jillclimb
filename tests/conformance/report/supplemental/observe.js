// The caller supplies a JSON argument. Indirect eval keeps each fixture's
// directives and globals separate from the observer and the assertion library.
(function ({profile, source, helper, baseline}) {
    const report = globalThis.print;
    const originalConsole = globalThis.console;
    let checks = 0, failed = 0, output = "";
    if (profile === "jerry") {
        globalThis.assert = function (value) {
            if (arguments.length !== 1 || value !== true) {
                failed ||= checks + 1;
                throw new Error("assertion failed");
            }
            checks++;
            return true;
        };
    } else if (profile === "chakra") {
        // Indexed prototype getters in the Array tests interfere with both
        // Array.push and shell logging. Keep the transcript in a string.
        function echo() {
            for (let i = 0; i < arguments.length; ++i) {
                output += (i ? " " : "") + `${arguments[i]}`;
            }
            output += "\n";
        }
        globalThis.WScript = {Echo: echo, Arguments: []};
        globalThis.print = echo;
        globalThis.console = {log: echo};
    }

    let error;
    try {
        if (helper) (0, eval)(helper);
        (0, eval)(source);
    } catch (e) {
        error = e?.message ? (e.name ? e.name + ": " : "") + e.message : String(e);
    } finally {
        if (profile === "chakra") {
            // A throwing shift can leave the shell unable to write its result.
            delete Object.prototype[0];
            delete Array.prototype[9];
            globalThis.print = report;
            globalThis.console = originalConsole;
        }
    }
    if (failed) {
        report("mismatch: assertion " + failed + " failed");
    } else if (error !== undefined) {
        const last = output.trimEnd().split("\n").pop();
        report("threw " + error.replace(/[\r\n]+/g, " ") + (last ? " after " + last : ""));
    } else if (profile === "chakra") {
        const actual = output.replace(/\0/g, "").replace(/\r+\n/g, "\n").split("\n");
        const expected = baseline.replace(/\r+\n/g, "\n").split("\n");
        let mismatch;
        for (let i = 0; i < Math.max(actual.length, expected.length); ++i) {
            if (actual[i] === expected[i]) continue;
            mismatch = "mismatch: line " + (i + 1) + ", expected " +
                JSON.stringify(expected[i]) + ", got " + JSON.stringify(actual[i]);
            // Show a difference in values before engine-specific error text.
            if (!actual[i]?.startsWith("TypeError : ") || !expected[i]?.startsWith("TypeError : ")) break;
        }
        report(mismatch || "pass (stdout matches baseline)");
    } else {
        report(profile === "jerry" ? "completed (" + checks + " assertions)" : "completed without throwing");
    }
})
