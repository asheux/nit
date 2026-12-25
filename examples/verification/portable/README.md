# Check an order in any language

An order may ship once, after payment. Paying again, shipping too early, or retrying a shipment should have no effect. `order.nit-model.json` describes this policy. Nit can check the model by itself or compare it with observations from a program you run separately.

From this directory, run the model check and any examples for which you have a runtime installed. Each example uses only its standard library.

```sh
nit verify --model order.nit-model.json

python3 order.py > python.json
nit verify --model order.nit-model.json --observations python.json

node order.js > node.json
nit verify --model order.nit-model.json --observations node.json

go run order.go > go.json
nit verify --model order.nit-model.json --observations go.json
```

Try a duplicate shipment. The first two events, `pay` and `ship`, reach `shipped`. The next `ship` issues another dispatch. The monitor records `breach` where the model expects `shipped`.

```sh
python3 order.py --buggy > buggy.json
nit verify --model order.nit-model.json --observations buggy.json --json
```

Look for `observed_safety.witness`. It shows the events `pay → ship → ship` that reach `breach` in the supplied rows. The reference model stays safe, so its top-level `witness` is null.

## Adapt the example

Each example calls a pure handler with payment and shipment flags, then passes its returned action to a separate monitor. The monitor remembers whether a charge or dispatch already happened. Once it observes a breach, it stays there.

In your language, reset a fixture for each state and event, exercise the real handler, and record its return value and calls to a fake payment or shipping service. Derive the next state from those observations. Counting actual dispatch calls catches duplicates even if the order still reports `shipped`. Copying expected states from the model would hide that bug.

Write one JSON object with `version` set to `2`, the starting state in `initial` (here `"unpaid"`), and a `transitions` array. When the starting state is unknown, use version 1 and omit `initial`. Nit can still compare the rows. Include exactly one row per state and event pair, including forbidden states. For example, `{"from":"paid","event":"ship","to":"shipped"}` records a successful shipment. This example has eight rows in total. Row order is arbitrary.

The check covers the model and the rows you supplied. It cannot establish that a monitor captured every effect or that a fixture represents every real order. Concurrent requests, crashes and payment failures need their own tests or a richer model.
