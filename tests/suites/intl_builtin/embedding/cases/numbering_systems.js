const systems = Intl.supportedValuesOf("numberingSystem");
let sorted = true;
let han = false;
let bold = false;
for (let i = 1; i < systems.length; ++i) {
  if (systems[i - 1] >= systems[i]) sorted = false;
  if (systems[i] === "hanidec") han = true;
  if (systems[i] === "mathbold") bold = true;
}
sorted && han && bold && systems.length === 78
  && systems[0] === "adlm" && systems[77] === "wcho";
