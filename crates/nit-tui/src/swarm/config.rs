use std::fs;
use std::path::Path;

use super::{Gate, GateBundle, SwarmDagValidationMode};

fn load_workspace_toml(workspace_root: &Path) -> Result<Option<toml::Value>, String> {
    let path = workspace_root.join(".nit").join("config.toml");
    let contents = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("failed reading {}: {err}", path.display())),
    };
    let value = toml::from_str::<toml::Value>(&contents)
        .map_err(|err| format!("failed parsing {}: {err}", path.display()))?;
    Ok(Some(value))
}

pub(super) fn gate_config(workspace_root: &Path) -> Result<Option<toml::Value>, String> {
    let mut value = load_workspace_toml(workspace_root)?;
    let Some(gates) = value
        .as_mut()
        .and_then(|v| v.get_mut("swarm"))
        .and_then(|v| v.as_table_mut())
        .and_then(|table| table.remove("gates"))
    else {
        return Ok(None);
    };
    if !gates.is_table() {
        return Err("swarm.gates must be a table".into());
    }
    Ok(Some(gates))
}

pub(super) fn read_workspace_gate_default(
    config: Option<&toml::Value>,
) -> Result<Option<String>, String> {
    let Some(default) = config.and_then(|g| g.get("default")) else {
        return Ok(None);
    };
    let default = default
        .as_str()
        .ok_or("swarm.gates.default must be a string")?
        .trim()
        .to_ascii_lowercase();
    if !matches!(default.as_str(), "none" | "auto") && GateBundle::from_label(&default).is_none() {
        return Err(format!("unknown swarm.gates.default '{default}'"));
    }
    Ok(Some(default))
}

/// Read project-specific custom gate definitions from `.nit/config.toml`.
/// Schema:
///
/// ```toml
/// [[swarm.gates.custom]]
/// name = "fmt"
/// command = "just fmt-check"
/// scoped_command = "just fmt-check-crates {cargo_packages}"  # optional
///
/// [[swarm.gates.custom]]
/// name = "test"
/// command = "just test"
/// scoped_command = "just test-crates {cargo_packages}"
/// ```
///
/// Returns `Ok(None)` when no custom gates are configured, `Ok(Some(gates))`
/// when at least one is defined, or `Err` on a malformed config file. When
/// custom gates are returned, they fully replace the auto-detected language
/// bundle — the project owner is asserting "these are my gates".
pub(super) fn read_workspace_custom_gates(
    config: Option<&toml::Value>,
) -> Result<Option<Vec<Gate>>, String> {
    let Some(custom) = config.and_then(|g| g.get("custom")) else {
        return Ok(None);
    };
    let array = custom
        .as_array()
        .ok_or("swarm.gates.custom must be an array of tables")?;
    if array.is_empty() {
        return Ok(None);
    }
    let mut gates = Vec::with_capacity(array.len());
    let mut names = std::collections::HashSet::new();
    for (idx, entry) in array.iter().enumerate() {
        let table = entry
            .as_table()
            .ok_or_else(|| format!("swarm.gates.custom[{idx}] must be a table"))?;
        let name = table
            .get("name")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| format!("swarm.gates.custom[{idx}].name is required"))?;
        if !names.insert(name) {
            return Err(format!("duplicate custom gate '{name}'"));
        }
        let command = table
            .get("command")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| format!("swarm.gates.custom[{idx}].command is required"))?
            .to_string();
        let scoped_command = table
            .get("scoped_command")
            .map(|value| {
                value
                    .as_str()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
                    .ok_or_else(|| format!("invalid swarm.gates.custom[{idx}].scoped_command"))
            })
            .transpose()?;
        // Custom labels are free-form. A legacy pseudo-command cannot
        // stand in for an executable check, even if only used when scoped.
        for value in std::iter::once(&command).chain(scoped_command.iter()) {
            if GateBundle::from_label(value) == Some(GateBundle::Genome)
                || value == "(evaluated locally by nit)"
            {
                return Err(super::RETIRED_GENOME_GATE.into());
            }
        }
        gates.push(Gate {
            name: name.into(),
            command,
            scoped_command,
        });
    }
    Ok(Some(gates))
}

pub(super) fn read_workspace_dag_validation_mode(
    workspace_root: &Path,
) -> Result<Option<SwarmDagValidationMode>, String> {
    let Some(value) = load_workspace_toml(workspace_root)? else {
        return Ok(None);
    };
    let Some(mode) = value
        .get("swarm")
        .and_then(|value| value.get("dag_validation"))
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Ok(None);
    };

    let mode = mode.to_ascii_lowercase();
    if mode == "strict" || mode == "hard-fail" || mode == "hard_fail" || mode == "hardfail" {
        return Ok(Some(SwarmDagValidationMode::Strict));
    }
    if mode == "repair"
        || mode == "best-effort"
        || mode == "best_effort"
        || mode == "auto-repair"
        || mode == "auto_repair"
    {
        return Ok(Some(SwarmDagValidationMode::Repair));
    }

    Err(format!(
        "invalid swarm.dag_validation value '{mode}' (expected 'strict' or 'repair')"
    ))
}
