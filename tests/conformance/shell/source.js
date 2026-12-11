// Receiver tests need a callable toSource. Support JSON-compatible data
// and the scalar and built-in receivers in the legacy shell table.
for (const type of [Object, Function, Array, String, Boolean, Number, Date, RegExp, Error]) {
    Object.defineProperty(type.prototype, "toSource", {
        configurable: true,
        writable: true,
        value: function toSource() {
            "use strict";
            if (this === undefined || this === null) throw new TypeError();
            if (typeof this === "function") return Function.prototype.toString.call(this);
            if (this instanceof Date) return "(new Date(" + this.getTime() + "))";
            if (this instanceof RegExp) return RegExp.prototype.toString.call(this);
            if (this instanceof Error) return "(new Error(" + JSON.stringify(this.message) + "))";
            const source = JSON.stringify(this);
            if (source === undefined) throw new TypeError();
            return source[0] === "{" ? "(" + source + ")" : source;
        }
    });
}
