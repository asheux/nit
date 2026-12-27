use std::collections::HashMap;

use super::constants::{
    NIT_PROMPT_TIERS_ENV, PROMPT_BUDGET_DEFAULT, PROMPT_BUDGET_INTEGRATE, PROMPT_BUDGET_JUDGE,
    PROMPT_BUDGET_PROPOSE, PROMPT_BUDGET_RESEARCH, PROMPT_BUDGET_REVIEW, PROMPT_BUDGET_TEST,
};
use super::types::{HandoffMode, SwarmHandoff};
use super::{normalize_role_label, per_dep_budget, SwarmTask};

#[derive(Clone, Debug)]
pub(crate) struct PromptBudgets {
    pub(crate) integrate: usize,
    pub(crate) judge: usize,
    pub(crate) propose: usize,
    pub(crate) review: usize,
    pub(crate) test: usize,
    pub(crate) research: usize,
    pub(crate) default: usize,
    pub(crate) tiers_enabled: bool,
}

impl Default for PromptBudgets {
    fn default() -> Self {
        Self {
            integrate: PROMPT_BUDGET_INTEGRATE,
            judge: PROMPT_BUDGET_JUDGE,
            propose: PROMPT_BUDGET_PROPOSE,
            review: PROMPT_BUDGET_REVIEW,
            test: PROMPT_BUDGET_TEST,
            research: PROMPT_BUDGET_RESEARCH,
            default: PROMPT_BUDGET_DEFAULT,
            tiers_enabled: true,
        }
    }
}

impl PromptBudgets {
    pub(crate) fn from_env() -> Self {
        let tiers_enabled = read_tiers_enabled();
        Self {
            integrate: read_role_override("INTEGRATE", PROMPT_BUDGET_INTEGRATE),
            judge: read_role_override("JUDGE", PROMPT_BUDGET_JUDGE),
            propose: read_role_override("PROPOSE", PROMPT_BUDGET_PROPOSE),
            review: read_role_override("REVIEW", PROMPT_BUDGET_REVIEW),
            test: read_role_override("TEST", PROMPT_BUDGET_TEST),
            research: read_role_override("RESEARCH", PROMPT_BUDGET_RESEARCH),
            default: read_role_override("DEFAULT", PROMPT_BUDGET_DEFAULT),
            tiers_enabled,
        }
    }

    pub(crate) fn for_role(&self, role: Option<&str>, writes: bool) -> usize {
        if !self.tiers_enabled {
            return usize::MAX;
        }
        match role.and_then(normalize_role_label).as_deref() {
            Some("integrate") => self.integrate,
            Some("judge") => self.judge,
            Some("propose") => self.propose,
            Some("review") => self.review,
            Some("test") => self.test,
            Some("research" | "computational-research") => self.research,
            _ if writes => self.integrate,
            _ => self.default,
        }
    }

    pub(crate) fn effective_budget(
        &self,
        role: Option<&str>,
        writes: bool,
        overrides: &HashMap<String, usize>,
    ) -> usize {
        if !self.tiers_enabled {
            return usize::MAX;
        }
        if let Some(canonical) = role.and_then(normalize_role_label) {
            if let Some(&v) = overrides.get(canonical.as_str()) {
                return v;
            }
        }
        self.for_role(role, writes)
    }
}

fn read_tiers_enabled() -> bool {
    match std::env::var(NIT_PROMPT_TIERS_ENV) {
        Ok(raw) => !matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off"
        ),
        Err(_) => true,
    }
}

fn read_role_override(role_token: &str, default: usize) -> usize {
    let key = format!("NIT_PROMPT_BUDGET_{role_token}");
    match std::env::var(&key) {
        Ok(raw) => raw.trim().parse::<usize>().unwrap_or(default),
        Err(_) => default,
    }
}

pub(crate) fn parse_override_token(token: &str) -> Result<(String, usize), String> {
    let trimmed = token.trim();
    let (role, value) = trimmed
        .split_once(':')
        .ok_or_else(|| format!("budget token `{trimmed}` must be ROLE:N"))?;
    let role = role.trim();
    if role.is_empty() {
        return Err(format!("budget token `{trimmed}` is missing a role"));
    }
    let canonical = normalize_role_label(role)
        .ok_or_else(|| format!("budget token `{trimmed}` has unknown role `{role}`"))?;
    let value = value.trim();
    if value.is_empty() {
        return Err(format!("budget token `{trimmed}` is missing a value"));
    }
    let (digits, multiplier) = match value
        .chars()
        .last()
        .map(|ch| ch.to_ascii_lowercase())
        .filter(|ch| *ch == 'k')
    {
        Some(_) => (&value[..value.len() - 1], 1024usize),
        None => (value, 1usize),
    };
    if digits.is_empty() {
        return Err(format!(
            "budget token `{trimmed}` is missing digits before `k`"
        ));
    }
    let base: usize = digits
        .parse()
        .map_err(|_| format!("budget token `{trimmed}` has non-numeric value `{value}`"))?;
    let resolved = base
        .checked_mul(multiplier)
        .ok_or_else(|| format!("budget token `{trimmed}` overflowed"))?;
    Ok((canonical, resolved))
}

/// Keep upstream payloads separate from operator text, checklists and
/// protocol fields. Neither arbitrary task IDs nor headings inside a reply
/// can change which bytes get trimmed.
pub(super) struct Dependency {
    /// Position in task.deps, independent of omitted entries and label formatting.
    pub index: usize,
    pub label: String,
    pub role: Option<String>,
    pub text: String,
}

pub(super) struct DependencyContext<'a> {
    pub handoffs: &'a mut [SwarmHandoff],
    pub entries: Vec<Dependency>,
    pub budget: usize,
}

impl DependencyContext<'_> {
    pub fn append(mut self, out: &mut String, task: &SwarmTask, footer_len: usize) {
        const SEP: &str = "\n---\nDEP: ";
        let fixed = out.len()
            + footer_len
            + self
                .entries
                .iter()
                .map(|entry| SEP.len() + entry.label.len() + 2)
                .sum::<usize>();
        let available = self.budget.saturating_sub(fixed);
        let size: usize = self.entries.iter().map(|entry| entry.text.len()).sum();
        if size > available {
            self.compact(task, available);
        }
        let mut judge_included = false;
        for entry in self.entries {
            let body = entry.text.trim();
            let receipt = &mut self.handoffs[entry.index];
            // Track the surviving UTF-8 payload, excluding our own markers
            // and the surrounding whitespace removed when emitting the body.
            receipt.bytes = entry.text[..receipt.bytes]
                .trim_start()
                .len()
                .min(body.len());
            if receipt.bytes == 0 {
                receipt.mode = HandoffMode::Omitted;
            } else if entry.role.as_deref() == Some("judge") {
                judge_included = true;
            }
            out.push_str(SEP);
            out.push_str(&entry.label);
            out.push('\n');
            out.push_str(body);
            out.push('\n');
        }
        if !judge_included {
            for receipt in self.handoffs.iter_mut() {
                if receipt.mode == HandoffMode::SummarizedViaJudge {
                    receipt.mode = HandoffMode::Omitted;
                }
            }
        }
    }

    fn compact(&mut self, task: &SwarmTask, available: usize) {
        let limit = per_dep_budget(task.role.as_deref(), task.writes, self.entries.len()) / 2;
        let mut size = 0;
        for entry in &mut self.entries {
            let text = &mut entry.text;
            if text.len() > limit {
                let mut end = limit;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                let receipt = &mut self.handoffs[entry.index];
                receipt.bytes = receipt.bytes.min(end);
                receipt.mode = HandoffMode::Truncated;
                text.truncate(end);
                text.push_str("\n[…truncated under prompt budget…]");
            }
            size += text.len();
        }
        // Preserve the judge's verdict until all proposals have been compacted.
        for role in ["propose", "judge"] {
            if size <= available {
                break;
            }
            let marker = format!(
                "[Dropped {role} dep payload — see .nit/swarm/<mission>/tasks/<dep>/output.md]"
            );
            for entry in &mut self.entries {
                if size <= available {
                    break;
                }
                if entry.role.as_deref() == Some(role) && entry.text.len() > marker.len() {
                    size -= entry.text.len() - marker.len();
                    entry.text.clone_from(&marker);
                    self.handoffs[entry.index].bytes = 0;
                }
            }
        }
    }
}
