//! `ssh --list`, `--stop` and `--close`.

use crate::failure::{Doing, VmError};
use crate::vm::{Runner, VmName, json, shown, unexpected, vm_shown};
use dekopon_provider_sdk::provider::method;
use serde::Deserialize;

/// `GET /v1/sessions`. Keys this version does not show are ignored.
#[derive(Deserialize)]
struct Listed {
    sessions: Vec<Session>,
    /// Present where the operator keeps disks.
    #[serde(default)]
    stopped: Vec<Stopped>,
    budget: Budget,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Session {
    name: String,
    profile: String,
    /// `pending`, `ready` or `down`; shown, never acted on.
    state: String,
    reason: Option<String>,
    #[serde(rename = "memoryMiB")]
    memory_mib: u64,
    #[serde(rename = "diskMiB")]
    disk_mib: Option<u64>,
    #[serde(rename = "diskUsedMiB")]
    disk_used_mib: Option<u64>,
    idle_seconds: u64,
    ends_in_seconds: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stopped {
    name: String,
    profile: String,
    #[serde(rename = "diskMiB")]
    disk_mib: u64,
    #[serde(rename = "diskUsedMiB")]
    disk_used_mib: u64,
    idle_seconds: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Budget {
    #[serde(rename = "memoryMiB")]
    memory_mib: u64,
    #[serde(rename = "memoryInUseMiB")]
    memory_in_use_mib: u64,
    sessions_in_use: u64,
    max_sessions: u32,
}

/// The table of the caller's VMs, with the budget under it.
pub(crate) fn list(runner: &Runner) -> Result<String, VmError> {
    let response = runner.send(runner.request(method::GET, "/v1/sessions")?, Doing::Session)?;
    Ok(table(&json(&response)?))
}

fn table(listed: &Listed) -> String {
    let none = || "-".to_owned();
    let disk = |used: u64, size: u64| format!("{used} of {size} MiB");
    let running = listed.sessions.iter().map(|vm| {
        [
            shown(&vm.profile, &vm.name),
            match &vm.reason {
                Some(reason) => format!("{} ({})", vm.state, reason.replace('_', " ")),
                None => vm.state.clone(),
            },
            format!("{} MiB", vm.memory_mib),
            vm.disk_used_mib
                .zip(vm.disk_mib)
                .map_or_else(none, |(used, size)| disk(used, size)),
            time(vm.idle_seconds),
            format!("in {}", time(vm.ends_in_seconds)),
        ]
    });
    let stopped = listed.stopped.iter().map(|vm| {
        [
            shown(&vm.profile, &vm.name),
            "stopped".to_owned(),
            none(),
            disk(vm.disk_used_mib, vm.disk_mib),
            time(vm.idle_seconds),
            none(),
        ]
    });
    let rows: Vec<_> = running.chain(stopped).collect();
    let mut text = String::new();
    if rows.is_empty() {
        text.push_str("You have no VMs.\n");
    } else {
        let head = ["VM", "STATE", "MEMORY", "DISK", "IDLE", "ENDS IF UNUSED"].map(str::to_owned);
        let mut widths = [0; 6];
        for row in std::iter::once(&head).chain(&rows) {
            for (width, cell) in widths.iter_mut().zip(row) {
                *width = cell.len().max(*width);
            }
        }
        for row in std::iter::once(&head).chain(&rows) {
            let line: String = row
                .iter()
                .zip(widths)
                .map(|(cell, width)| format!("{cell:width$}  "))
                .collect();
            text.push_str(line.trim_end());
            text.push('\n');
        }
    }
    let Budget {
        memory_mib,
        memory_in_use_mib,
        sessions_in_use,
        max_sessions,
    } = &listed.budget;
    text.push_str(&format!(
        "\nYou run {sessions_in_use} of {max_sessions} VMs.\nThis machine's VMs, everyone's together, use {memory_in_use_mib} of {memory_mib} MiB; {} MiB is free.\n",
        memory_mib.saturating_sub(*memory_in_use_mib)
    ));
    text
}

/// A length of time to two units at most.
fn time(seconds: u64) -> String {
    match (seconds / 3_600, seconds / 60 % 60) {
        (0, 0) => format!("{seconds} s"),
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

/// A stop's refusal explains itself.
#[derive(Deserialize)]
struct StopRefusal {
    message: String,
}

/// A close's refusal is a code alone.
#[derive(Deserialize)]
struct CloseRefusal {
    error: CloseCode,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CloseCode {
    UnknownSession,
    SessionDeleteFailed,
    SessionDeleteTimeout,
}

/// Ends the VM and keeps its files.
pub(crate) fn stop(runner: &Runner, vm: &VmName) -> Result<String, VmError> {
    let route = format!("{}/stop", vm.route());
    let response = runner.send(runner.request(method::POST, &route)?, Doing::Session)?;
    if response.status == 204 {
        return Ok(format!(
            "{vm} is stopped and its files are kept. Its next command starts it again.\n"
        ));
    }
    Err(match serde_json::from_slice(&response.body) {
        Ok(StopRefusal { message }) => VmError::Session(vm_shown(&message, vm)),
        Err(_) => unexpected(response.status, &response.body, Doing::Session),
    })
}

/// Ends the VM and deletes its files.
pub(crate) fn close(runner: &Runner, vm: &VmName) -> Result<String, VmError> {
    let response = runner.send(runner.request(method::DELETE, &vm.route())?, Doing::Session)?;
    if response.status == 204 {
        return Ok(format!("{vm} is closed and its files are deleted.\n"));
    }
    let Ok(CloseRefusal { error }) = serde_json::from_slice(&response.body) else {
        return Err(unexpected(response.status, &response.body, Doing::Session));
    };
    Err(VmError::Session(match error {
        CloseCode::UnknownSession => format!("you have no VM named {vm}; `ssh --list` shows yours"),
        CloseCode::SessionDeleteFailed | CloseCode::SessionDeleteTimeout => format!(
            "{vm} is not gone yet; the runner keeps trying, and `ssh --list` shows it until then"
        ),
    }))
}
