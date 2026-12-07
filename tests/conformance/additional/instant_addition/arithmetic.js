// Projection of polyfill/test/thorough/instantaddition.mjs. See Temporal.LICENSE.
"use strict";

function arithmetic(instant, duration, operation, inverse) {
    if (typeof instant[operation] !== "function" ||
        typeof instant[inverse] !== "function" ||
        typeof instant.equals !== "function" ||
        typeof duration.negated !== "function") {
        return "missing Temporal method";
    }

    const timestamp = instant.toString();
    let units = duration.toString();
    if (duration.milliseconds > 999 || duration.microseconds > 999 || duration.nanoseconds > 999) {
        units += `(${BigInt(duration.milliseconds)},${BigInt(duration.microseconds)},${BigInt(duration.nanoseconds)})`;
    }
    if (duration.blank !== false || duration.years !== 0 || duration.months !== 0 ||
        duration.weeks !== 0 || duration.days !== 0) {
        return "ineligible duration";
    }

    let result;
    try {
        result = instant[operation](duration);
    } catch (error) {
        if (!(error instanceof RangeError)) throw error;
        // The same method must also produce a valid upstream answer.
        const one = new Temporal.Duration(0, 0, 0, 0, 0, 0, 0, 0, 0, 1);
        const witness = new Temporal.Instant(0n)[operation](one);
        return `${timestamp}|${units}|RangeError|${witness}`;
    }

    const text = `${result}`;
    const equal = instant[inverse](duration.negated()).equals(result);
    return `${timestamp}|${units}|${equal === true ? "equal" : "unequal"}|${text}`;
}
