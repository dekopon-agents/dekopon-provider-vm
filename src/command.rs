use crate::{
    Artifact, ArtifactInput, Cancel, CancelInput, CloseInput, Exec, ExecInput, Job, JobInput,
    ListInput, SessionClose, SessionList, Vm,
};
use dekopon_provider_sdk::provider::{Proposal, Usage};
use dekopon_provider_sdk::{SecretDrn, SecretUseProposal, VmPrecondition};
use std::collections::BTreeSet;

use crate::Operation;

pub(crate) const MAX_ARGV: usize = 70;
pub(crate) const MAX_BYTES: usize = 24_576;
pub(crate) const USAGE: &str = "usage: ssh [--session NAME] [--secret DRN [--precondition SLOT=DRN]...] [--timeout SECONDS] PROFILE -- ARGV...\n       ssh --job JOBID [--wait SECONDS] [--secret DRN]\n       ssh --cancel JOBID [--secret DRN]\n       ssh --artifacts [--session NAME] [--secret DRN] PROFILE [PATH]\n       ssh --list [--secret DRN]\n       ssh --close [--session NAME] [--secret DRN]\ntry 'ssh --help'\n";
pub(crate) const HELP: &str = "ssh: broker-authorized commands in vm-runner jails (not SSH transport).\n\nssh [--session NAME] [--secret DRN [--precondition SLOT=DRN]...] [--timeout SECONDS] PROFILE -- ARGV...\nssh --job JOBID [--wait SECONDS] [--secret DRN]\nssh --cancel JOBID [--secret DRN]\nssh --artifacts [--session NAME] [--secret DRN] PROFILE [PATH]\nssh --list [--secret DRN]\nssh --close [--session NAME] [--secret DRN]\n\n--list shows the caller's hosts. --close waits until the session's pod is gone.\n--cancel ends one running job and keeps its session, files and browser:\ncancelled ends it; finished means it had already ended (read it with --job);\nvm-unknown-job means no job has that ID; vm-cancel-unsupported means the\nVM's guest cannot end commands yet and the command runs on.\nSession defaults to default; timeout is 1-25 seconds (default 25).\n--wait 1-25 seconds (no default) lets vm-runner hold a running job read until\nthe job finishes or the wait ends; poll with --wait, not sleep.\nNAME and PROFILE: lowercase letters, digits and hyphens, 1-63 characters,\nstarting with a letter or digit. Stdin passes through to exec.\nOmit --secret to use the broker's configured default, or pass a bare drn:secret:<path>.\n\n--precondition SLOT=DRN starts the VM with a login at /run/preconditions/SLOT, or\nprints every reason it couldn't. Repeat it for another slot. Your instructions\nname the slot, the login's secret and the runner's secret:\n  ssh --secret drn:secret:vm/runner --precondition persona=drn:secret:site/buyer qa -- browse open https://site.example\nIt needs --secret with the runner's secret, even when that is the default.\nThe login is there only if the VM is started with it, and any command can be the\none that starts it, browse --help included: put both flags on the first command.\nIt lasts at most five minutes, so log in at once. To switch persona, close the\nsession (ssh --close) and start another.\n\nThe broker authorizes and injects the Bearer token; this provider never sees it.\nArtifacts return UTF-8 text up to 64 KiB, otherwise metadata only.\n.png/.jpg/.jpeg/.gif attach for inspection; .mp4 attaches for outbound use only.\nA separately authorized `asset send N` delivers an attached asset to chat.\nArtifact reads require a flat name: [A-Za-z0-9][A-Za-z0-9._-]{0,127}.\nCopy other files to a flat name under /artifacts first; listing shows all paths.\nWithout PATH, --artifacts lists the session's artifacts.\njail tools: `browse --help` (run: ssh PROFILE -- browse --help); `ffmpeg` and `node` are there too.\n-h, --help prints this help. No retries; poll an unknown outcome with --job.\n";
const SECRET: &str = "ssh: --secret requires one bare secret DRN\n";
pub(crate) const PRECONDITION_SLOT: &str = "ssh: --precondition takes SLOT=DRN, the slot and the login's secret from your instructions (e.g. --precondition persona=drn:secret:site/buyer); SLOT is 1-255 ASCII letters, digits, - or _\n";
pub(crate) const PRECONDITION_REPEATED: &str =
    "ssh: --precondition names one slot twice: give each slot once, with the one login you want\n";
pub(crate) const PRECONDITION_SECRET: &str = "ssh: --precondition needs --secret DRN too: add the runner's secret from your instructions, even if it is the default\n";
pub(crate) const PRECONDITION_FORM: &str = "ssh: --precondition only goes with a command: ssh --secret DRN --precondition SLOT=DRN PROFILE -- ARGV...; leave it off --job, --cancel, --artifacts, --list and --close\n";
pub(crate) const ARTIFACT_PATH: &str = "ssh: artifact reads require a flat name; copy the file to a flat name under /artifacts first (e.g. ssh --secret DRN PROFILE -- cp 'dir/a b.png' /artifacts/shot.png)\n";

pub(crate) fn name(s: &str) -> bool {
    (1..=63).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
pub(crate) fn job_id(s: &str) -> bool {
    (1..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}
pub(crate) fn path(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn slot(s: &str) -> bool {
    (1..=255).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub(crate) fn propose(argv: &[String], stdin_piped: bool) -> Result<Proposal<Vm>, Usage> {
    let parsed = parse(argv, stdin_piped).map_err(Usage::new)?;
    let secret_use =
        secret_use(parsed.operation, parsed.secret, &parsed.logins).map_err(Usage::new)?;
    Ok(match secret_use {
        Some(secret_use) => parsed.proposal.with_secret_use(secret_use),
        None => parsed.proposal,
    })
}

/// The bearer alone, or with the logins a VM starts with. An `Err` holds every line to fix.
fn secret_use(
    operation: Operation,
    secret: Option<SecretDrn>,
    logins: &[&str],
) -> Result<Option<SecretUseProposal>, String> {
    if logins.is_empty() {
        return Ok(secret.map(|secret| SecretUseProposal::HttpBearer { secret }));
    }
    if !matches!(operation, Operation::Exec) {
        return Err(PRECONDITION_FORM.to_owned());
    }
    let preconditions: Vec<_> = logins
        .iter()
        .filter_map(|login| precondition(login))
        .collect();
    let slots: BTreeSet<_> = preconditions.iter().map(|login| &login.name).collect();
    let problems: String = [
        (preconditions.len() < logins.len(), PRECONDITION_SLOT),
        (slots.len() < preconditions.len(), PRECONDITION_REPEATED),
        (secret.is_none(), PRECONDITION_SECRET),
    ]
    .into_iter()
    .filter_map(|(found, line)| found.then_some(line))
    .collect();
    match secret {
        Some(secret) if problems.is_empty() => Ok(Some(SecretUseProposal::VmPreconditions {
            secret,
            preconditions,
        })),
        _ => Err(problems),
    }
}

/// One `SLOT=DRN`; the refusal text is fixed, so a malformed value is only `None`.
fn precondition(value: &str) -> Option<VmPrecondition> {
    let (name, secret) = value.split_once('=').filter(|(name, _)| slot(name))?;
    Some(VmPrecondition {
        name: name.to_owned(),
        secret: secret.parse().ok()?,
    })
}

struct Parsed<'a> {
    operation: Operation,
    proposal: Proposal<Vm>,
    secret: Option<SecretDrn>,
    /// Each `--precondition` value as typed.
    logins: Vec<&'a str>,
}

fn parse(argv: &[String], stdin_piped: bool) -> Result<Parsed<'_>, &'static str> {
    let argv_bytes = argv
        .iter()
        .map(String::len)
        .try_fold(0usize, usize::checked_add)
        .ok_or(USAGE)?;
    if argv.len() > MAX_ARGV || argv_bytes > MAX_BYTES {
        return Err(USAGE);
    }
    let mut index = 0;
    let mut session = None;
    let mut secret = None;
    let mut logins = Vec::new();
    let mut timeout = None;
    let mut wait = None;
    let mut operation = None;
    let mut job = None;
    let mut positional = Vec::new();
    let mut exec = None;
    while let Some(arg) = argv.get(index) {
        index += 1;
        match arg.as_str() {
            "-h" | "--help" => return Err(HELP),
            "--" => {
                exec = Some(&argv[index..]);
                break;
            }
            "--secret" => {
                if secret.is_some() {
                    return Err(SECRET);
                }
                secret = Some(
                    take(argv, &mut index)
                        .map_err(|_| SECRET)?
                        .parse::<SecretDrn>()
                        .map_err(|_| SECRET)?,
                );
            }
            "--precondition" => {
                logins.push(take(argv, &mut index).map_err(|_| PRECONDITION_SLOT)?);
            }
            "--session" => {
                if session.is_some() {
                    return Err(USAGE);
                }
                session = Some(take(argv, &mut index)?);
            }
            "--timeout" => {
                if timeout.is_some() {
                    return Err(USAGE);
                }
                timeout = Some(seconds(take(argv, &mut index)?)?);
            }
            "--wait" => {
                if wait.is_some() {
                    return Err(USAGE);
                }
                wait = Some(seconds(take(argv, &mut index)?)?);
            }
            "--job" | "--cancel" => {
                if operation.is_some() {
                    return Err(USAGE);
                }
                operation = Some(if arg == "--job" {
                    Operation::Job
                } else {
                    Operation::Cancel
                });
                job = Some(take(argv, &mut index)?);
            }
            "--artifacts" => {
                if operation.is_some() {
                    return Err(USAGE);
                }
                operation = Some(Operation::Artifact);
            }
            "--list" | "--close" => {
                if operation.is_some() {
                    return Err(USAGE);
                }
                operation = Some(if arg == "--list" {
                    Operation::List
                } else {
                    Operation::Close
                });
            }
            s if s.starts_with('-') => {
                return Err(
                    if matches!(operation, Some(Operation::Artifact)) && !positional.is_empty() {
                        ARTIFACT_PATH
                    } else {
                        USAGE
                    },
                );
            }
            s => positional.push(s),
        }
    }
    let op = operation.unwrap_or(Operation::Exec);
    if wait.is_some() && !matches!(op, Operation::Job) {
        return Err(USAGE);
    }
    let name = session.unwrap_or("default");
    if !self::name(name) {
        return Err(USAGE);
    }
    let proposal = match op {
        Operation::Job | Operation::Cancel => {
            if session.is_some() || timeout.is_some() || exec.is_some() || !positional.is_empty() {
                return Err(USAGE);
            }
            let id = job.filter(|s| job_id(s)).ok_or(USAGE)?;
            match op {
                Operation::Job => Proposal::to::<Job>(JobInput {
                    job_id: id.into(),
                    wait_seconds: wait,
                }),
                Operation::Cancel => Proposal::to::<Cancel>(CancelInput { job_id: id.into() }),
                _ => return Err(USAGE),
            }
        }
        Operation::List | Operation::Close => {
            if timeout.is_some() || exec.is_some() || !positional.is_empty() {
                return Err(USAGE);
            }
            match op {
                Operation::List if session.is_none() => Proposal::to::<SessionList>(ListInput {}),
                Operation::Close => Proposal::to::<SessionClose>(CloseInput { name: name.into() }),
                _ => return Err(USAGE),
            }
        }
        Operation::Exec => {
            if positional.len() != 1 || !self::name(positional[0]) {
                return Err(USAGE);
            }
            let args = exec
                .filter(|a| {
                    !a.is_empty() && !a[0].is_empty() && a.iter().all(|s| !s.contains('\0'))
                })
                .ok_or(USAGE)?;
            Proposal::to::<Exec>(ExecInput {
                profile: positional[0].into(),
                name: name.into(),
                argv: args.to_vec(),
                stdin_piped,
                stdin_budget: stdin_piped.then_some(MAX_BYTES - argv_bytes),
                deadline_ms: timeout.unwrap_or(25) * 1000,
            })
        }
        Operation::Artifact => {
            if timeout.is_some()
                || exec.is_some()
                || !(1..=2).contains(&positional.len())
                || !self::name(positional[0])
            {
                return Err(USAGE);
            }
            let path = positional
                .get(1)
                .map(|p| {
                    if !self::path(p) {
                        return Err(ARTIFACT_PATH);
                    }
                    Ok((*p).to_owned())
                })
                .transpose()?;
            Proposal::to::<Artifact>(ArtifactInput {
                profile: positional[0].into(),
                name: name.into(),
                path,
            })
        }
    };
    Ok(Parsed {
        operation: op,
        proposal,
        secret,
        logins,
    })
}

/// A whole number of seconds, 1-25.
fn seconds(value: &str) -> Result<u32, &'static str> {
    if !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(USAGE);
    }
    value
        .parse::<u32>()
        .ok()
        .filter(|n| (1..=25).contains(n))
        .ok_or(USAGE)
}

fn take<'a>(args: &'a [String], index: &mut usize) -> Result<&'a str, &'static str> {
    let value = args.get(*index).ok_or(USAGE)?;
    *index += 1;
    Ok(value)
}
