use std::collections::HashMap;

use super::constants::{
    NIT_PROMPT_TIERS_ENV, PROMPT_BUDGET_DEFAULT, PROMPT_BUDGET_INTEGRATE, PROMPT_BUDGET_JUDGE,
    PROMPT_BUDGET_PROPOSE, PROMPT_BUDGET_RESEARCH, PROMPT_BUDGET_REVIEW, PROMPT_BUDGET_TEST,
};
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

pub(crate) fn apply_prompt_budget(
    prompt: &mut String,
    budget: usize,
    task: &SwarmTask,
    effective_dep_count: usize,
) {
    if budget == usize::MAX || prompt.len() <= budget {
        return;
    }
    halve_dep_payloads(prompt, task, effective_dep_count);
    for role in ["propose", "judge"] {
        if prompt.len() <= budget {
            return;
        }
        drop_dep_payloads_matching(prompt, budget, role);
    }
}

fn halve_dep_payloads(prompt: &mut String, task: &SwarmTask, effective_dep_count: usize) {
    let per_dep = per_dep_budget(task.role.as_deref(), task.writes, effective_dep_count);
    let halved = per_dep / 2;
    if halved == 0 {
        return;
    }
    let Some(section) = find_dep_section_bounds(prompt) else {
        return;
    };
    let blocks = collect_dep_blocks(prompt, &section);
    if blocks.is_empty() {
        return;
    }
    let mut rebuilt = String::with_capacity(section.body_end - section.body_start);
    rebuilt.push_str(&prompt[section.body_start..blocks[0].header_start]);
    for block in &blocks {
        rebuilt.push_str(&prompt[block.header_start..block.payload_start]);
        let payload = &prompt[block.payload_start..block.end];
        rebuilt.push_str(&truncate_with_marker(payload, halved));
        if !rebuilt.ends_with('\n') {
            rebuilt.push('\n');
        }
    }
    let mut new_prompt = String::with_capacity(prompt.len());
    new_prompt.push_str(&prompt[..section.body_start]);
    new_prompt.push_str(&rebuilt);
    new_prompt.push_str(&prompt[section.body_end..]);
    *prompt = new_prompt;
}

fn drop_dep_payloads_matching(prompt: &mut String, budget: usize, role_filter: &str) {
    let Some(section) = find_dep_section_bounds(prompt) else {
        return;
    };
    let marker = format!(
        "[Dropped {role_filter} dep payload — see .nit/swarm/<mission>/tasks/<dep>/output.md]\n"
    );
    let mut remaining = prompt.len();
    let mut offset = 0;
    let mut compact = String::new();
    for block in collect_dep_blocks(prompt, &section) {
        if remaining <= budget {
            break;
        }
        let length = block.end - block.payload_start;
        if length <= marker.len() || !dep_label_role_matches(&block.label, role_filter) {
            continue;
        }
        compact.push_str(&prompt[offset..block.payload_start]);
        compact.push_str(&marker);
        offset = block.end;
        remaining -= length - marker.len();
    }
    if offset > 0 {
        compact.push_str(&prompt[offset..]);
        *prompt = compact;
    }
}

struct DepSection {
    body_start: usize,
    body_end: usize,
}

struct DepBlock {
    header_start: usize,
    payload_start: usize,
    end: usize,
    label: String,
}

const DEP_SECTION_MARKERS: &[&str] = &[
    "\n## IMPLEMENTATION PLAN (BINDING — follow verbatim)",
    "\nDependency outputs (",
    "\nDependency outputs:",
];

const SECTION_TERMINATORS: &[&str] = &[
    "\nRespond with:",
    "\n## PREVIOUS RUN",
    "\n## STRUCTURED ARTIFACTS",
    "\n## SIGN-OFF",
    "\n## GENOME LANDSCAPE",
];

fn find_dep_section_bounds(prompt: &str) -> Option<DepSection> {
    let header_start = DEP_SECTION_MARKERS
        .iter()
        .filter_map(|m| prompt.find(m))
        .min()?;
    let body_start = prompt[header_start..]
        .find('\n')
        .map(|i| header_start + i + 1)
        .unwrap_or(prompt.len());
    let mut body_end = prompt.len();
    for terminator in SECTION_TERMINATORS {
        if let Some(rel) = prompt[body_start..].find(terminator) {
            body_end = body_end.min(body_start + rel);
        }
    }
    Some(DepSection {
        body_start,
        body_end,
    })
}

fn collect_dep_blocks(prompt: &str, section: &DepSection) -> Vec<DepBlock> {
    const SEPARATOR: &str = "\n---\nDEP: ";
    let body = &prompt[section.body_start..section.body_end];
    let mut blocks = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel) = body[cursor..].find(SEPARATOR) {
        let abs_match = section.body_start + cursor + rel;
        let header_start = abs_match + 1;
        let label_start = abs_match + SEPARATOR.len();
        let label_end = prompt[label_start..]
            .find('\n')
            .map(|i| label_start + i)
            .unwrap_or(section.body_end);
        let payload_start = (label_end + 1).min(section.body_end);
        let next_rel = body[(cursor + rel + 1)..].find(SEPARATOR);
        let end = match next_rel {
            Some(rel2) => section.body_start + cursor + rel + 1 + rel2,
            None => section.body_end,
        };
        let label = prompt[label_start..label_end].trim().to_string();
        blocks.push(DepBlock {
            header_start,
            payload_start,
            end,
            label,
        });
        let advance = end - section.body_start;
        cursor = if advance > cursor {
            advance
        } else {
            cursor + rel + 1
        };
        if cursor >= body.len() {
            break;
        }
    }
    blocks
}

fn dep_label_role_matches(label: &str, role_filter: &str) -> bool {
    label
        .split_whitespace()
        .next()
        .map(|first| first.to_ascii_lowercase().starts_with(role_filter))
        .unwrap_or(false)
}

fn truncate_with_marker(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut boundary = max_bytes;
    while boundary > 0 && !text.is_char_boundary(boundary) {
        boundary -= 1;
    }
    let mut out = String::with_capacity(boundary + 32);
    out.push_str(&text[..boundary]);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("[…truncated under prompt budget…]\n");
    out
}
