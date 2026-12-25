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
    /// Every profile there is, the same for every caller. An older runner sends none.
    #[serde(default)]
    profiles: Vec<Profile>,
}

#[derive(Deserialize)]
struct Profile {
    name: String,
    /// The sites a VM of it can reach, as the operator wrote them.
    opens: Vec<String>,
    /// The slots it needs a login in.
    takes: Vec<String>,
    #[serde(rename = "memoryMiB")]
    memory_mib: u64,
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

/// The table of the caller's VMs, with the budget and the profiles there are under it.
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
    text.push_str(&profiles(&listed.profiles));
    text
}

/// What there is to ask for. The runner doesn't know who may start one, so the text says that a
/// start can be refused.
fn profiles(profiles: &[Profile]) -> String {
    if profiles.is_empty() {
        return String::new();
    }
    let memory = |profile: &Profile| profile.memory_mib.to_string();
    let name_width = profiles.iter().map(|profile| profile.name.len()).max();
    let memory_width = profiles.iter().map(|profile| memory(profile).len()).max();
    let (name_width, memory_width) = (
        name_width.unwrap_or_default(),
        memory_width.unwrap_or_default(),
    );
    let mut text = "\nVMs you can ask for:\n".to_owned();
    for profile in profiles {
        let start = format!(
            "  {:name_width$}  {:>memory_width$} MiB  ",
            profile.name,
            memory(profile)
        );
        let opens = match profile.opens.as_slice() {
            [] => "no site".to_owned(),
            sites => sites.join(", "),
        };
        text.push_str(&format!("{start}opens {opens}\n"));
        let needs = match profile.takes.as_slice() {
            [] => continue,
            [_] => "a login",
            _ => "logins",
        };
        let flags: String = profile
            .takes
            .iter()
            .map(|slot| format!(" --precondition {slot}=LOGIN@SITE"))
            .collect();
        text.push_str(&format!(
            "{:indent$}needs {needs}:{flags} (your logins: ssh --help)\n",
            "",
            indent = start.len()
        ));
    }
    text.push_str(
        "If a rule refuses a start, that is final: this person or this chat isn't allowed that VM. Say so, and don't try another name.\n",
    );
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
