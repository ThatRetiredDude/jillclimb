import "1";
export { default as value } from "2";
import value from "2";
import * as ns from "2";
globalThis.data = value;
globalThis.read = () => ns.default;
globalThis.names = Object.keys(ns).join();
