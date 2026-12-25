function handle(paid, shipped, event) {
  if (event === "pay" && !paid) return "charge";
  if (event === "ship" && paid && !shipped) return "dispatch";
  return "ignore";
}

function observe(state, effect) {
  if (effect === "ignore") return state;
  if (effect === "charge" && state === "unpaid") return "paid";
  if (effect === "dispatch" && state === "paid") return "shipped";
  return "breach";
}

const transitions = [];
for (const state of ["unpaid", "paid", "shipped", "breach"]) {
  for (const event of ["pay", "ship"]) {
    const effect = handle(state === "paid" || state === "shipped", state === "shipped", event);
    transitions.push({ from: state, event, to: observe(state, effect) });
  }
}
console.log(JSON.stringify({ version: 2, initial: "unpaid", transitions }));
