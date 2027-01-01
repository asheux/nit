//! Display names are independent of routing. Recompute them from the saved
//! mission and slot so a retry, sparse start or replay cannot reshuffle them.
use super::SWARM_CLONE_INFIX;

#[rustfmt::skip]
const NAMES: [&str; 64] = [
    "Kestrel", "Lynx", "Wren", "Heron", "Drake", "Puma", "Orca", "Swift",
    "Hawk", "Otter", "Finch", "Fox", "Robin", "Falcon", "Owl", "Bison",
    "Raven", "Crane", "Bear", "Piper", "Tiger", "Moth", "Badger", "Kite",
    "Dove", "Wolf", "Ibex", "Seal", "Stag", "Gecko", "Panda", "Manta",
    "Lark", "Elk", "Osprey", "Swan", "Hare", "Rook", "Cobra", "Moose",
    "Starling", "Jay", "Lion", "Macaw", "Koala", "Jaguar", "Zebra", "Dingo",
    "Eagle", "Puffin", "Sparrow", "Yak", "Marten", "Ibis", "Egret", "Marlin",
    "Plover", "Ram", "Sable", "Wombat", "Ocelot", "Rhino", "Condor", "Newt",
];

#[rustfmt::skip]
const MODIFIERS: [&str; 64] = [
    "Amber", "Arctic", "Azure", "Bronze", "Copper", "Coral", "Dawn", "Dusk",
    "Ember", "Frost", "Gold", "Indigo", "Jade", "Lunar", "Onyx", "Ruby",
    "Silver", "Solar", "Teal", "Violet", "Birch", "Cedar", "Cobalt", "Cyan",
    "Dune", "Echo", "Flint", "Forest", "Glacier", "Ivory", "Jet", "Lagoon",
    "Lime", "Maple", "Mist", "Moss", "Neon", "North", "Ocean", "Opal",
    "Orbit", "Pearl", "Pine", "Plum", "Polar", "Quartz", "Rain", "Reef",
    "River", "Rose", "Sage", "Sand", "Scarlet", "Sky", "Slate", "Snow",
    "Stone", "Storm", "Sun", "Tidal", "Topaz", "Vale", "West", "Winter",
];

pub(crate) fn clone_callsign(id: &str) -> Option<String> {
    let (base, rest) = id.split_once(SWARM_CLONE_INFIX)?;
    let (mission, number) = rest.rsplit_once("-clone-")?;
    if base.is_empty() || mission.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let slot = number.parse::<usize>().ok()?.checked_sub(1)?;
    let seed = blake3::hash(mission.as_bytes());
    let [start, step, tint, shift, ..] = *seed.as_bytes();
    // Odd strides permute a power-of-two list without a registry or retries.
    // Change the modifier on each lap through the animals. For very large
    // teams a generation number keeps every pair unique.
    let index = slot % NAMES.len();
    let name = NAMES[(start as usize + index * (step | 1) as usize) % NAMES.len()];
    let lap = slot / NAMES.len();
    if lap == 0 {
        return Some(name.to_owned());
    }
    let color =
        MODIFIERS[(tint as usize + index * (shift | 1) as usize + lap - 1) % MODIFIERS.len()];
    let generation = (lap - 1) / MODIFIERS.len() + 1;
    Some(if generation == 1 {
        format!("{color} {name}")
    } else {
        format!("{color} {name} {generation}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn names_do_not_depend_on_launch_order_or_team_size() {
        let name = |n| clone_callsign(&format!("worker#swarm-mis-020-clone-{n:02}")).unwrap();
        let names = (1..=10_000).rev().map(name).collect::<HashSet<_>>();
        assert_eq!(names.len(), 10_000);
        assert!((1..=64).all(|n| !name(n).contains(' ')));
        assert!(names.contains(&name(95)));
        assert!((1..=64).any(|n| {
            Some(name(n)) != clone_callsign(&format!("worker#swarm-mis-021-clone-{n:02}"))
        }));
        for invalid in [
            "worker",
            "worker#chat-clone-01",
            "worker#swarm-x-clone-00",
            "worker#swarm-mis-020-clone-01-more",
            "worker#swarm--clone-01",
        ] {
            assert!(clone_callsign(invalid).is_none());
        }
    }
}
