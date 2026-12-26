//! The `ssh` and `scp` argv grammar. `scp` arrives as `ssh` with [`SCP`] in front.

use crate::vm::{self, VmName};
use crate::{
    CopyIn, CopyInInput, CopyOut, CopyOutInput, Exec, ExecInput, ListInput, SessionClose,
    SessionList, SessionStop, Vm, VmInput,
};
use dekopon_provider_sdk::provider::{Proposal, Usage};
use dekopon_provider_sdk::{SecretDrn, SecretUseProposal, VmPrecondition};
use std::borrow::Cow;
use std::collections::BTreeSet;

/// The private leading word the `scp` alias adds; a person never types it.
pub(crate) const SCP: &str = "--scp";
pub(crate) const MAX_ARGV: usize = 70;
pub(crate) const MAX_BYTES: usize = 24_576;
/// The runner's own limit, starting included.
pub(crate) const MAX_SECONDS: u32 = 240;
pub(crate) const MAX_PATH: usize = 4_096;

const SSH_USAGE: &str = "usage: ssh [--timeout SECONDS] [--secret DRN] [--precondition SLOT=DRN[@SITE]]... VM -- COMMAND...\n       ssh --list | --stop VM | --close VM [--secret DRN]\nVM is PROFILE or PROFILE/LABEL. Try 'ssh --help'.\n";
const SCP_USAGE: &str = "usage: scp [--secret DRN] FILE VM:PATH\n       scp [--secret DRN] VM:PATH [FILE]\nVM is PROFILE or PROFILE/LABEL. Try 'scp --help'.\n";

// An agent's prompt carries each page, cut at 2,048 bytes.
pub(crate) const SSH_HELP: &str = "\
ssh: run commands in your own small VMs (a command word, not SSH transport).

  ssh qa/buyer -- browse snapshot   run a command; starts the VM if needed
  ssh --list                        your VMs, the budget and the VMs there are
  ssh --stop qa/buyer               end the VM, keep its files
  ssh --close qa/buyer              end the VM, delete its files

A VM is PROFILE or PROFILE/LABEL. `ssh --list` shows each PROFILE, the sites it opens
and the login it needs. If a rule refuses a start, it's final: this person or chat
isn't allowed that VM. Say so; try no other name. Each label is a VM with its own
files and browser; PROFILE alone is PROFILE/default.

ssh waits, prints the command's output and exits with its status. A command
may take 240 seconds, a start included; --timeout SECONDS shortens it. For longer
work: ssh VM -- sh -c 'setsid -f make > make.log 2>&1', then read make.log.
You get 64 KiB of stdout and the last 1 KiB of stderr: write more to a file and scp
it. Words after -- are one argv, not a shell line: use sh -c for pipes and 2>&1.
Piped stdin goes to the command, up to 24 KiB with the argv; use scp for more.

Exit status, besides the command's own:
  75   no room for another VM; stop or close one, then retry
  124  the time limit ended the command
  137  it was killed, for example out of memory
  255  ssh itself failed, and says how
  2    a mistake in the command line

The `vm` skill lists the browser's commands, so start no VM to look them up.
`ffmpeg` and `node` are in the VM too. `scp --help` copies files.
--secret DRN names another login for the runner.

--precondition SLOT=DRN@SITE first signs the VM's browser in to SITE, the one you'll
open: no login page, no file. `ssh --help` lists your logins; leave out @SITE if
yours is for one site:
  ssh --precondition persona=drn:secret:site/buyer@https://pr-12.site.example qa -- pwd
Repeat it per slot. Send it at each start, and on a running VM to sign in again or
as someone else. If the site refuses, nothing runs.
";
pub(crate) const SCP_HELP: &str = "\
scp: copy one file into or out of a VM.

  scp chat-asset:3 qa/buyer:cart.csv         a file from the chat, in
  scp notes/cart.csv qa/buyer:cart.csv       a workspace file, in
  scp qa/buyer:/artifacts/checkout.mp4 .     out, to the workspace
  scp qa/buyer:/artifacts/home.png           out, attached for the chat

A VM is PROFILE or PROFILE/LABEL, as in ssh. PATH may hold spaces if you quote the
word; without a leading slash it is under /home/jail. A copy replaces a file that is
there, and the directory must exist. Write ./a:b for a workspace name with a colon.

Attaching a file does not send it. Use the reference returned with the attachment
as an unquoted word, for example `asset send chat-asset:7`.
Sending needs separate permission. If refused, say so and stop.

A file may be 8 MiB. Copying in starts the VM if needed. Exit status is 75 when
there's no room, 255 when the copy failed.
--secret DRN picks a login for the runner; leave it out to use the broker's default.
";
pub(crate) const PRECONDITION_SLOT: &str = "ssh: --precondition takes SLOT=DRN or SLOT=DRN@SITE (e.g. --precondition persona=drn:secret:site/buyer); `ssh --list` shows a VM's slots and `ssh --help` your logins; SLOT is 1-255 ASCII letters, digits, - or _\n";
pub(crate) const PRECONDITION_SITE: &str = "ssh: --precondition takes one site after the @, as in SLOT=DRN@https://NAME.site.example: https:// and a host, with no *, user or path, not even a last /\n";
pub(crate) const PRECONDITION_REPEATED: &str =
    "ssh: --precondition names one slot twice: give each slot once, with the one login you want\n";
pub(crate) const PRECONDITION_FORM: &str = "ssh: --precondition only goes with a command: ssh --precondition SLOT=DRN@SITE VM -- COMMAND...; leave it off scp, --list, --stop and --close\n";
const SECRET: &str = "ssh: --secret requires one bare secret DRN; `ssh --help` lists your logins\n";

type Refusal = Cow<'static, str>;

/// Whether the argv asks for help before any `--`, and which page.
pub(crate) fn help(argv: &[String]) -> Option<&'static str> {
    argv.iter()
        .take_while(|word| *word != "--")
        .any(|word| word == "-h" || word == "--help")
        .then(|| {
            if argv.first().is_some_and(|word| word == SCP) {
                SCP_HELP
            } else {
                SSH_HELP
            }
        })
}

pub(crate) fn propose(argv: &[String], stdin_piped: bool) -> Result<Proposal<Vm>, Usage> {
    let (proposal, secret_use) = match argv.split_first() {
        Some((first, rest)) if first == SCP => scp(rest),
        _ => ssh(argv, stdin_piped),
    }
    .map_err(Usage::new)?;
    Ok(match secret_use {
        Some(secret_use) => proposal.with_secret_use(secret_use),
        None => proposal,
    })
}

type Parsed = (Proposal<Vm>, Option<SecretUseProposal>);

fn bearer(secret: SecretDrn) -> SecretUseProposal {
    SecretUseProposal::HttpBearer { secret }
}

/// The bearer alone, or the logins a command brings; the broker adds the runner's bearer where
/// none is named. A refusal holds every line to fix.
fn secret_use(
    verb: Verb,
    secret: Option<SecretDrn>,
    logins: &[Option<&String>],
) -> Result<Option<SecretUseProposal>, Refusal> {
    if logins.is_empty() {
        return Ok(secret.map(bearer));
    }
    if !matches!(verb, Verb::Run) {
        return Err(PRECONDITION_FORM.into());
    }
    // A DRN holds no `@`, so the first one ends it.
    let sites_are_good = logins
        .iter()
        .flatten()
        .filter_map(|login| login.split_once('@'))
        .all(|(_, site)| is_site(site));
    let preconditions: Vec<_> = logins
        .iter()
        .filter_map(|login| precondition((*login)?))
        .collect();
    let slots: BTreeSet<_> = preconditions.iter().map(|login| &login.name).collect();
    let problems: String = [
        (preconditions.len() < logins.len(), PRECONDITION_SLOT),
        (!sites_are_good, PRECONDITION_SITE),
        (slots.len() < preconditions.len(), PRECONDITION_REPEATED),
    ]
    .into_iter()
    .filter_map(|(found, line)| found.then_some(line))
    .collect();
    if !problems.is_empty() {
        return Err(problems.into());
    }
    Ok(Some(match secret {
        Some(secret) => SecretUseProposal::VmPreconditions {
            secret,
            preconditions,
        },
        None => SecretUseProposal::VmPreconditionsWithDefault { preconditions },
    }))
}

/// One `SLOT=DRN` or `SLOT=DRN@SITE`, its site not yet judged. The refusal text is fixed, so a
/// malformed value is only `None`.
fn precondition(value: &str) -> Option<VmPrecondition> {
    let (login, site) = match value.split_once('@') {
        Some((login, site)) => (login, Some(site.to_owned())),
        None => (value, None),
    };
    let (name, secret) = login.split_once('=')?;
    let slot = (1..=255).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    Some(VmPrecondition {
        name: slot.then(|| name.to_owned())?,
        secret: secret.parse().ok()?,
        site,
    })
}

/// `https://` and a host, with or without a port. Whether the login is for it is the broker's say.
fn is_site(site: &str) -> bool {
    let Some(authority) = site.strip_prefix("https://") else {
        return false;
    };
    let (host, port) = authority.split_once(':').unwrap_or((authority, "443"));
    !host.is_empty()
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
        && !port.is_empty()
        && port.bytes().all(|byte| byte.is_ascii_digit())
}

/// What an `ssh` line does; `Run` until a flag says otherwise.
#[derive(Clone, Copy)]
enum Verb {
    Run,
    List,
    Stop,
    Close,
}

fn ssh(argv: &[String], stdin_piped: bool) -> Result<Parsed, Refusal> {
    let bytes = argv.iter().map(String::len).sum::<usize>();
    if argv.len() > MAX_ARGV || bytes > MAX_BYTES {
        return Err(format!(
            "ssh: a command may have {MAX_ARGV} words and {MAX_BYTES} bytes; this one has {} and {bytes}. Put it in a file, scp the file in and run that.\n",
            argv.len()
        )
        .into());
    }
    let mut words = argv.iter();
    let (mut verb, mut secret, mut timeout, mut vm, mut command) =
        (Verb::Run, None, None, None, None);
    // Each `--precondition` value as typed.
    let mut logins = Vec::new();
    while let Some(word) = words.next() {
        let named = match word.as_str() {
            "--" => {
                command = Some(words.as_slice());
                break;
            }
            "--secret" => {
                once(&mut secret, drn(words.next())?, SECRET)?;
                continue;
            }
            "--precondition" => {
                logins.push(words.next());
                continue;
            }
            "--timeout" => {
                once(&mut timeout, seconds(words.next())?, SSH_USAGE)?;
                continue;
            }
            "--list" => Verb::List,
            "--stop" => Verb::Stop,
            "--close" => Verb::Close,
            option if option.starts_with('-') => {
                return Err(format!("ssh: there is no option {option}\n{SSH_USAGE}").into());
            }
            name => {
                once(&mut vm, vm_name(name)?, SSH_USAGE)?;
                continue;
            }
        };
        if !matches!(verb, Verb::Run) {
            return Err(SSH_USAGE.into());
        }
        verb = named;
    }
    let secret_use = secret_use(verb, secret, &logins)?;
    let proposal = match (verb, vm, command, timeout) {
        (Verb::Run, Some(vm), Some(command), timeout) => {
            if command.first().is_none_or(String::is_empty)
                || command.iter().any(|word| word.contains('\0'))
            {
                return Err(SSH_USAGE.into());
            }
            Proposal::to::<Exec>(ExecInput {
                profile: vm.profile,
                name: vm.label,
                argv: command.to_vec(),
                stdin_piped,
                stdin_budget: stdin_piped.then_some(MAX_BYTES - bytes),
                deadline_ms: timeout.unwrap_or(MAX_SECONDS) * 1_000,
            })
        }
        (Verb::List, None, None, None) => Proposal::to::<SessionList>(ListInput {}),
        (Verb::Stop, Some(vm), None, None) => Proposal::to::<SessionStop>(VmInput::from(vm)),
        (Verb::Close, Some(vm), None, None) => Proposal::to::<SessionClose>(VmInput::from(vm)),
        (Verb::Run | Verb::List | Verb::Stop | Verb::Close, _, _, _) => {
            return Err(SSH_USAGE.into());
        }
    };
    Ok((proposal, secret_use))
}

/// One end of a copy.
enum End {
    Vm(VmName, String),
    Asset(String),
    File(String),
}

fn scp(argv: &[String]) -> Result<Parsed, Refusal> {
    let mut words = argv.iter();
    let mut secret = None;
    let mut ends = Vec::new();
    let mut options = true;
    while let Some(word) = words.next() {
        match word.as_str() {
            "--" if options => options = false,
            "--secret" if options => once(&mut secret, drn(words.next())?, SECRET)?,
            "--precondition" if options => return Err(PRECONDITION_FORM.into()),
            option if options && option.starts_with('-') => {
                return Err(format!("scp: there is no option {option}\n{SCP_USAGE}").into());
            }
            word => ends.push(end(word)?),
        }
    }
    let mut ends = ends.into_iter();
    let proposal = match (ends.next(), ends.next(), ends.next()) {
        (Some(End::Asset(from)), Some(End::Vm(vm, path)), None) => {
            if is_directory(&path) {
                return Err(format!(
                    "scp: a chat file has no name of its own here; give it one, as in {vm}:cart.csv\n"
                )
                .into());
            }
            copy_in(from, vm, path)
        }
        (Some(End::File(from)), Some(End::Vm(vm, path)), None) => {
            let name = file_name(&from);
            let path = match path.as_str() {
                "." => name.to_owned(),
                directory if is_directory(directory) => format!("{directory}{name}"),
                _ => path,
            };
            copy_in(from, vm, path)
        }
        (Some(End::Vm(vm, path)), to, None) if !path.is_empty() && !path.ends_with('/') => {
            let to = match to {
                None => None,
                Some(End::File(to)) => Some(to),
                Some(End::Vm(..)) => {
                    return Err(
                        "scp: one end must be here: copy the file out with `scp VM:PATH .`, then in\n"
                            .into(),
                    );
                }
                Some(End::Asset(_)) => {
                    return Err(
                        "scp: leave out the chat-asset: `scp VM:PATH` attaches the file for the chat\n"
                            .into(),
                    );
                }
            };
            Proposal::to::<CopyOut>(CopyOutInput {
                profile: vm.profile,
                name: vm.label,
                path,
                to,
            })
        }
        _ => return Err(SCP_USAGE.into()),
    };
    Ok((proposal, secret.map(bearer)))
}

fn copy_in(from: String, vm: VmName, path: String) -> Proposal<Vm> {
    Proposal::to::<CopyIn>(CopyInInput {
        from,
        profile: vm.profile,
        name: vm.label,
        path,
    })
}

fn end(word: &str) -> Result<End, Refusal> {
    if word.is_empty() || word.contains('\0') || word.len() > MAX_PATH {
        return Err(SCP_USAGE.into());
    }
    if vm::is_asset(word) {
        return Ok(End::Asset(word.to_owned()));
    }
    Ok(match word.split_once(':') {
        Some((vm, path)) => match VmName::parse(vm) {
            Some(vm) => End::Vm(vm, path.to_owned()),
            None => End::File(word.to_owned()),
        },
        None => End::File(word.to_owned()),
    })
}

/// A destination that names a directory by its spelling: the home directory or `dir/`.
fn is_directory(path: &str) -> bool {
    path.is_empty() || path == "." || path.ends_with('/')
}

/// A path's last name.
pub(crate) fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

fn vm_name(word: &str) -> Result<VmName, Refusal> {
    VmName::parse(word).ok_or_else(|| {
        format!(
            "ssh: {word:?} is not a VM's name. It is PROFILE or PROFILE/LABEL, each of lowercase letters, digits and hyphens, at most 63.\n{SSH_USAGE}"
        )
        .into()
    })
}

fn drn(word: Option<&String>) -> Result<SecretDrn, Refusal> {
    word.and_then(|word| word.parse().ok())
        .ok_or_else(|| SECRET.into())
}

fn seconds(word: Option<&String>) -> Result<u32, Refusal> {
    word.filter(|word| word.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|word| word.parse().ok())
        .filter(|seconds| (1..=MAX_SECONDS).contains(seconds))
        .ok_or_else(|| format!("ssh: --timeout takes whole seconds, 1 to {MAX_SECONDS}\n").into())
}

/// Sets an option the first time and refuses a second.
fn once<T>(slot: &mut Option<T>, value: T, refusal: &'static str) -> Result<(), Refusal> {
    match slot.replace(value) {
        None => Ok(()),
        Some(_) => Err(refusal.into()),
    }
}
