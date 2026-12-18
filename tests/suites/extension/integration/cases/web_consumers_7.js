Object.defineProperty(obj, "hidden", { value: legacy, enumerable: legacy });
!Object.getOwnPropertyDescriptor(obj, "hidden").enumerable;
