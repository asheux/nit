"""Emit observations for a single order. Use --buggy to allow duplicate dispatch."""
import argparse
import json


def handle(paid, shipped, event, buggy=False):
    if event == "pay" and not paid:
        return "charge"
    if event == "ship" and paid and (buggy or not shipped):
        return "dispatch"
    return "ignore"


def observe(state, effect):
    if effect == "ignore":
        return state
    if effect == "charge" and state == "unpaid":
        return "paid"
    if effect == "dispatch" and state == "paid":
        return "shipped"
    return "breach"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--buggy", action="store_true")
    args = parser.parse_args()
    rows = []
    for state in ("unpaid", "paid", "shipped", "breach"):
        for event in ("pay", "ship"):
            effect = handle(state in ("paid", "shipped"), state == "shipped", event, args.buggy)
            rows.append({"from": state, "event": event, "to": observe(state, effect)})
    print(json.dumps({"version": 2, "initial": "unpaid", "transitions": rows}))
