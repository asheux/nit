package main

import (
	"encoding/json"
	"os"
)

func handle(paid, shipped bool, event string) string {
	if event == "pay" && !paid {
		return "charge"
	}
	if event == "ship" && paid && !shipped {
		return "dispatch"
	}
	return "ignore"
}

func observe(state, effect string) string {
	switch {
	case effect == "ignore":
		return state
	case effect == "charge" && state == "unpaid":
		return "paid"
	case effect == "dispatch" && state == "paid":
		return "shipped"
	default:
		return "breach"
	}
}

func main() {
	var rows []map[string]string
	for _, state := range []string{"unpaid", "paid", "shipped", "breach"} {
		for _, event := range []string{"pay", "ship"} {
			effect := handle(state == "paid" || state == "shipped", state == "shipped", event)
			rows = append(rows, map[string]string{"from": state, "event": event, "to": observe(state, effect)})
		}
	}
	report := map[string]any{"version": 2, "initial": "unpaid", "transitions": rows}
	if err := json.NewEncoder(os.Stdout).Encode(report); err != nil {
		panic(err)
	}
}
