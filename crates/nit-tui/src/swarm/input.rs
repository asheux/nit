//! Fit shared reports before dispatch. Operator text and the task protocol
//! are never candidates for excerpting.
use std::borrow::Cow;

use nit_core::AppState;

use super::clones::swarm_clone_base_id;
use super::CODEX_INPUT_BYTES;

// Leave space for the turn binding and follow-up framing added by the runner.
// The final transport check also covers unusually large operator additions.
const FRAMING: usize = 4096;

pub(super) fn room(state: Option<&AppState>, agent: &str) -> usize {
    let Some(state) = state else {
        return CODEX_INPUT_BYTES - FRAMING;
    };
    let base = swarm_clone_base_id(agent).unwrap_or(agent);
    let claude = state
        .agents
        .agents_get(agent)
        .or_else(|| state.agents.agents_get(base))
        .is_some_and(|lane| lane.is_claude());
    let windows = if claude {
        &state.agents.claude_effective_context_window_tokens
    } else {
        &state.agents.codex_effective_context_window_tokens
    };
    // The UI estimates four bytes/token. Target half a known fresh window,
    // leaving room for instructions, tool use, the answer and tokenizer skew.
    let target = windows
        .get(agent)
        .or_else(|| windows.get(base))
        .copied()
        .filter(|&n| n > 0)
        .map(|tokens| (tokens as usize).saturating_mul(2))
        .unwrap_or(CODEX_INPUT_BYTES);
    if claude {
        target
    } else {
        target.min(CODEX_INPUT_BYTES)
    }
    .saturating_sub(FRAMING)
}

pub(super) struct Report<'a> {
    pub header: String,
    pub body: Cow<'a, str>,
    pub priority: bool,
}

/// Admit auxiliary evidence first when everything fits. Otherwise reserve
/// at least half the available space for the reports themselves.
pub(super) fn auxiliary_room(room: usize, reports: &[Report<'_>]) -> usize {
    let bytes = reports
        .iter()
        .map(|r| r.header.len() + r.body.len() + 1)
        .sum::<usize>();
    room - bytes.min(room / 2)
}

const NOTICE: &str = "\nReports exceed the input budget. Some content is excerpted or omitted. Flag evidence gaps and do not infer missing findings.\n";
const GAP: &str = "\n[…middle omitted for input limit…]\n";

/// Preserve short results first. Split the rest equally among the longer
/// reports, independently of completion order. When a judge has already
/// reconciled the work, protect up to half the space for its verdict and
/// other priority reports before sharing the remainder across all reports.
fn allocate(reports: &[Report<'_>], mut room: usize) -> Vec<Option<usize>> {
    let mut shares = vec![None; reports.len()];
    let mut order = Vec::with_capacity(reports.len());
    for priority in [true, false] {
        for (i, report) in reports
            .iter()
            .enumerate()
            .filter(|(_, r)| r.priority == priority)
        {
            let len = report.body.trim().len();
            // A header alone is useless. Even when there are more headers
            // than space, leave a readable excerpt for each admitted source.
            let initial = len.min(128);
            let cost = report.header.len() + 1 + initial;
            if cost <= room {
                room -= cost;
                shares[i] = Some(initial);
                if len > initial {
                    order.push((i, len - initial));
                }
            }
        }
        if priority {
            let mut reserve = room / 2;
            distribute(&mut order, &mut shares, &mut reserve);
            room -= room / 2 - reserve;
        }
    }
    distribute(&mut order, &mut shares, &mut room);
    shares
}

fn distribute(order: &mut [(usize, usize)], shares: &mut [Option<usize>], room: &mut usize) {
    order.sort_unstable_by_key(|&(_, remaining)| remaining);
    let count = order.len();
    for (pos, (index, remaining)) in order.iter_mut().enumerate() {
        let n = (*remaining).min(*room / (count - pos));
        *room -= n;
        *remaining -= n;
        *shares[*index].as_mut().expect("admitted report") += n;
    }
}

/// Return the actual bytes of each original body sent, excluding our own
/// framing and any omission marker. Never split a UTF-8 scalar.
pub(super) fn append(out: &mut String, reports: &[Report<'_>], room: usize) -> Vec<usize> {
    let total: usize = reports
        .iter()
        .map(|r| r.header.len() + r.body.trim().len() + 1)
        .sum();
    let shares = if total > room {
        // If mandatory instructions alone fill the soft target, borrow
        // the warning from the framing reserve. Never hide missing inputs.
        out.push_str(NOTICE);
        Some(allocate(reports, room.saturating_sub(NOTICE.len())))
    } else {
        None
    };
    reports
        .iter()
        .enumerate()
        .map(|(i, report)| {
            let body = report.body.trim();
            let Some(n) = shares.as_ref().map_or(Some(body.len()), |v| v[i]) else {
                return 0;
            };
            out.push_str(&report.header);
            let used = if n == body.len() {
                out.push_str(body);
                n
            } else {
                let keep = n - GAP.len();
                let mut end = keep / 2;
                while !body.is_char_boundary(end) {
                    end -= 1;
                }
                let mut start = body.len() - (keep - end);
                while !body.is_char_boundary(start) {
                    start += 1;
                }
                out.push_str(&body[..end]);
                out.push_str(GAP);
                out.push_str(&body[start..]);
                end + body.len() - start
            };
            out.push('\n');
            used
        })
        .collect()
}
