//! Broker-only imports deliberately prevent execution under a direct, non-broker host.

use dekopon_provider_sdk::provider::endpoint::Base;
use dekopon_provider_sdk::provider::{
    self, Alias, Assets, Capability, Http, Proposal, Provider, Settings as ProviderSettings,
    Stdout, Storage, Usage, Workspace,
};
use dekopon_provider_sdk::{EffectKind, RiskLevel};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::io::{Read, Write};
use std::num::NonZeroU8;

mod command;
mod copy;
mod failure;
mod sessions;
mod vm;

use copy::Here;
use failure::VmError;
use vm::{Executed, Runner, VmName};

// The `vm` and `vm-pictures` Agent Skills: untrusted model text that grants nothing.
dekopon_provider_sdk::skills!("vm/SKILL.md", "vm-pictures/SKILL.md");

/// Broker-authorized VM provider.
pub struct Vm;
/// Runs one command in a VM and waits for it.
pub struct Exec;
/// Copies one file into a VM.
pub struct CopyIn;
/// Copies one file out of a VM.
pub struct CopyOut;
/// Lists the caller's VMs and the budget.
pub struct SessionList;
/// Ends a VM and keeps its files.
pub struct SessionStop;
/// Ends a VM and deletes its files.
pub struct SessionClose;

/// The `ssh` and `scp` argv.
pub struct VmArgs {
    words: Vec<String>,
}

#[derive(clap::Parser)]
#[command(name = "ssh", disable_help_flag = true)]
struct RawArgs {
    #[arg(trailing_var_arg = true, allow_hyphen_values = true, num_args = 0..)]
    words: Vec<String>,
}

impl clap::CommandFactory for VmArgs {
    fn command() -> clap::Command {
        RawArgs::command()
    }
    fn command_for_update() -> clap::Command {
        RawArgs::command_for_update()
    }
}

impl clap::FromArgMatches for VmArgs {
    fn from_arg_matches(matches: &clap::ArgMatches) -> Result<Self, clap::Error> {
        let RawArgs { words } = <RawArgs as clap::FromArgMatches>::from_arg_matches(matches)?;
        if let Some(page) = command::help(&words) {
            // Only clap's own help flag makes an error that prints a page as it is.
            <RawArgs as clap::CommandFactory>::command()
                .disable_help_flag(false)
                .override_help(page)
                .try_get_matches_from(["ssh", "--help"])?;
        }
        Ok(Self { words })
    }
    fn update_from_arg_matches(&mut self, matches: &clap::ArgMatches) -> Result<(), clap::Error> {
        *self = Self::from_arg_matches(matches)?;
        Ok(())
    }
}

impl clap::Parser for VmArgs {}

impl Provider for Vm {
    const ID: &'static str = "vm";
    const COMMAND_WORDS: &'static [&'static str] = &["ssh"];
    const ALIASES: &'static [Alias] = &[Alias {
        name: "scp",
        word: "ssh",
        args: &[command::SCP],
    }];
    const DESCRIPTION: &'static str = "Runs commands in small VMs and copies files in and out.";
    type Args = VmArgs;
    type Capabilities = (
        Exec,
        CopyIn,
        CopyOut,
        SessionList,
        SessionStop,
        SessionClose,
    );
    fn propose(args: VmArgs, stdin_piped: bool) -> Result<Proposal<Self>, Usage> {
        command::propose(&args.words, stdin_piped)
    }
}

/// Owner-authored configuration.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    base_url: Base,
    /// Whether this deployment grants the copies a workspace. The host replaces the whole result
    /// of a call that touches a workspace it does not have, so the owner says it here.
    #[serde(default = "granted")]
    workspace: bool,
}

const fn granted() -> bool {
    true
}

/// One command and the VM it runs in.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecInput {
    #[schemars(regex(pattern = "^[a-z0-9][a-z0-9-]{0,62}$"))]
    profile: String,
    #[schemars(regex(pattern = "^[a-z0-9][a-z0-9-]{0,62}$"))]
    name: String,
    #[schemars(length(min = 1, max = 70))]
    argv: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    stdin_piped: bool,
    /// Remaining original argv + stdin byte allowance. Only an argv proposal sets this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stdin_budget: Option<usize>,
    /// The command's whole time, starting the VM included.
    #[schemars(range(min = 1000, max = 240000))]
    deadline_ms: u32,
}

/// One file into a VM.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CopyInInput {
    /// `chat-asset:N`, or a path in the workspace.
    #[schemars(length(min = 1, max = 4096))]
    from: String,
    #[schemars(regex(pattern = "^[a-z0-9][a-z0-9-]{0,62}$"))]
    profile: String,
    #[schemars(regex(pattern = "^[a-z0-9][a-z0-9-]{0,62}$"))]
    name: String,
    #[schemars(length(min = 1, max = 4096))]
    path: String,
}

/// One file out of a VM.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CopyOutInput {
    #[schemars(regex(pattern = "^[a-z0-9][a-z0-9-]{0,62}$"))]
    profile: String,
    #[schemars(regex(pattern = "^[a-z0-9][a-z0-9-]{0,62}$"))]
    name: String,
    #[schemars(length(min = 1, max = 4096))]
    path: String,
    /// A path in the workspace; absent, the file is attached for the chat.
    #[schemars(length(min = 1, max = 4096))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    to: Option<String>,
}

/// The listing takes nothing.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListInput {}

/// The VM to stop or close.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmInput {
    #[schemars(regex(pattern = "^[a-z0-9][a-z0-9-]{0,62}$"))]
    profile: String,
    #[schemars(regex(pattern = "^[a-z0-9][a-z0-9-]{0,62}$"))]
    name: String,
}

impl From<VmName> for VmInput {
    fn from(vm: VmName) -> Self {
        Self {
            profile: vm.profile,
            name: vm.label,
        }
    }
}

fn vm(profile: &str, name: &str) -> Result<VmName, VmError> {
    VmName::new(profile, name).ok_or(VmError::Input("that is not a VM's name"))
}

fn say(out: &mut Stdout, line: &str) -> Result<(), VmError> {
    out.write_all(line.as_bytes())
        .map_err(VmError::OutputClosed)
}

impl Capability for Exec {
    type Provider = Vm;
    const NAME: &'static str = "exec";
    const DESCRIPTION: &'static str = "Run one command in a VM and wait for it.";
    const EFFECT: EffectKind = EffectKind::ExternalWrite;
    const RISK: RiskLevel = RiskLevel::High;
    type Input = ExecInput;
    type Needs = (Http, ProviderSettings<Settings>);
    type Error = VmError;
    fn run(
        input: ExecInput,
        (http, settings): Self::Needs,
        out: &mut Stdout,
    ) -> Result<(), VmError> {
        let vm = vm(&input.profile, &input.name)?;
        let argv_bytes = input.argv.iter().map(String::len).sum::<usize>();
        if input.argv.first().is_none_or(String::is_empty)
            || input.argv.len() > command::MAX_ARGV
            || argv_bytes > command::MAX_BYTES
            || input.argv.iter().any(|word| word.contains('\0'))
            || !(1_000..=command::MAX_SECONDS * 1_000).contains(&input.deadline_ms)
        {
            return Err(VmError::Input("that is not a command ssh can run"));
        }
        let mut body = json!({"argv": input.argv, "deadlineMs": input.deadline_ms});
        // Piped data is read whole first, so a VM is not started for input that cannot be sent.
        if input.stdin_piped {
            let rest = command::MAX_BYTES - argv_bytes;
            let budget = input.stdin_budget.map_or(rest, |budget| budget.min(rest));
            body["stdin"] = piped(budget)?.into();
        }
        let settings = settings.into_inner();
        let runner = Runner {
            http,
            base: settings.base_url,
        };
        let executed = runner.exec(&vm, &body)?;
        finish(executed, &vm, input.deadline_ms / 1_000, out)
    }
}

fn piped(budget: usize) -> Result<String, VmError> {
    let mut bytes = Vec::new();
    if let Some(stdin) = provider::stdin() {
        stdin
            .take(budget as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(VmError::Stdin)?;
    }
    if bytes.len() > budget {
        return Err(VmError::StdinTooLong);
    }
    String::from_utf8(bytes).map_err(VmError::StdinNotText)
}

/// Prints what the command printed and exits as it did.
fn finish(executed: Executed, vm: &VmName, seconds: u32, out: &mut Stdout) -> Result<(), VmError> {
    let Executed {
        exit_code,
        stdout,
        stderr,
        truncated,
        timed_out,
    } = executed;
    let mut errors = String::new();
    let status = match u8::try_from(exit_code) {
        _ if timed_out => {
            errors.push_str(&format!(
                "ssh: the {seconds} s time limit ended the command; for longer work: ssh {vm} -- sh -c 'setsid -f COMMAND > LOG 2>&1', then read LOG\n"
            ));
            TIMED_OUT
        }
        Ok(status) => status,
        Err(_) => {
            // The runner gives a signal as a negative number, a shell as 128 and the number.
            let signal = exit_code
                .checked_neg()
                .and_then(|signal| u8::try_from(signal).ok())
                .filter(|signal| (1..=127).contains(signal))
                .ok_or(VmError::ExitCode(exit_code))?;
            errors.push_str(&format!("ssh: signal {signal} ended the command\n"));
            128 + signal
        }
    };
    if truncated {
        errors.push_str(&format!(
            "ssh: the output was cut at 64 KiB; write it to a file and copy that out with `scp {vm}:FILE .`\n"
        ));
    }
    let errors = with_stderr(errors, &stderr, vm);
    say(out, &stdout)?;
    match NonZeroU8::new(status) {
        Some(status) => Err(VmError::Exited {
            status,
            stderr: errors,
        }),
        None => {
            if !errors.is_empty() {
                write_stderr(&errors);
            }
            Ok(())
        }
    }
}

/// `timeout(1)`'s exit status.
const TIMED_OUT: u8 = 124;

/// What the broker passes on of a call's stderr. It cuts the end off, where a compiler or a script
/// says what went wrong.
pub(crate) const STDERR: usize = 1_024;

/// The provider's own lines, then the command's stderr or as much of its end as fits.
fn with_stderr(mut lines: String, stderr: &str, vm: &VmName) -> String {
    if lines.len() + stderr.len() <= STDERR {
        lines.push_str(stderr);
        return lines;
    }
    lines.push_str(&format!(
        "ssh: stderr had {} bytes and this is the end of it; for all of it on stdout: ssh {vm} -- sh -c 'COMMAND 2>&1'\n",
        stderr.len()
    ));
    let start = stderr.ceil_char_boundary(stderr.len() - STDERR.saturating_sub(lines.len()));
    lines.push_str(&stderr[start..]);
    lines
}

/// The SDK writes stderr only for a failure, and a command can succeed with something on it.
#[cfg(target_arch = "wasm32")]
fn write_stderr(text: &str) {
    dekopon_provider_sdk::export_bindings::dekopon::stdio::streams::write_stderr(text);
}

#[cfg(not(target_arch = "wasm32"))]
fn write_stderr(text: &str) {
    eprint!("{text}");
}

/// Both copies are local writes: the broker gives a workspace to no external write, and gives a
/// local write the whole of it, though copying in only reads.
type CopyNeeds = (Http, Assets, Storage<Workspace>, ProviderSettings<Settings>);

fn copying((http, assets, workspace, settings): CopyNeeds) -> (Runner, Here) {
    let settings = settings.into_inner();
    (
        Runner {
            http,
            base: settings.base_url,
        },
        Here {
            assets,
            workspace: settings.workspace.then_some(workspace),
        },
    )
}

impl Capability for CopyIn {
    type Provider = Vm;
    const NAME: &'static str = "copy-in";
    const DESCRIPTION: &'static str = "Copy one chat or workspace file into a VM.";
    const EFFECT: EffectKind = EffectKind::LocalWrite;
    const RISK: RiskLevel = RiskLevel::Low;
    type Input = CopyInInput;
    type Needs = CopyNeeds;
    type Error = VmError;
    fn run(input: CopyInInput, needs: CopyNeeds, out: &mut Stdout) -> Result<(), VmError> {
        let vm = vm(&input.profile, &input.name)?;
        let (runner, here) = copying(needs);
        say(
            out,
            &copy::copy_in(&runner, &here, &input.from, &vm, &input.path)?,
        )
    }
}

impl Capability for CopyOut {
    type Provider = Vm;
    const NAME: &'static str = "copy-out";
    const DESCRIPTION: &'static str =
        "Copy one file out of a VM, to the workspace or attached for the chat.";
    const EFFECT: EffectKind = EffectKind::LocalWrite;
    const RISK: RiskLevel = RiskLevel::Low;
    type Input = CopyOutInput;
    type Needs = CopyNeeds;
    type Error = VmError;
    fn run(input: CopyOutInput, needs: CopyNeeds, out: &mut Stdout) -> Result<(), VmError> {
        let vm = vm(&input.profile, &input.name)?;
        let (runner, here) = copying(needs);
        say(
            out,
            &copy::copy_out(&runner, &here, &vm, &input.path, input.to.as_deref())?,
        )
    }
}

type SessionNeeds = (Http, ProviderSettings<Settings>);

fn runner((http, settings): SessionNeeds) -> Runner {
    Runner {
        http,
        base: settings.into_inner().base_url,
    }
}

impl Capability for SessionList {
    type Provider = Vm;
    const NAME: &'static str = "session.list";
    const DESCRIPTION: &'static str = "List the caller's VMs and what is left of the budget.";
    const EFFECT: EffectKind = EffectKind::ReadOnly;
    const RISK: RiskLevel = RiskLevel::Low;
    type Input = ListInput;
    type Needs = SessionNeeds;
    type Error = VmError;
    fn run(ListInput {}: ListInput, needs: SessionNeeds, out: &mut Stdout) -> Result<(), VmError> {
        say(out, &sessions::list(&runner(needs))?)
    }
}

impl Capability for SessionStop {
    type Provider = Vm;
    const NAME: &'static str = "session.stop";
    const DESCRIPTION: &'static str = "End a VM and keep its files.";
    const EFFECT: EffectKind = EffectKind::ExternalWrite;
    const RISK: RiskLevel = RiskLevel::Low;
    type Input = VmInput;
    type Needs = SessionNeeds;
    type Error = VmError;
    fn run(input: VmInput, needs: SessionNeeds, out: &mut Stdout) -> Result<(), VmError> {
        let vm = vm(&input.profile, &input.name)?;
        say(out, &sessions::stop(&runner(needs), &vm)?)
    }
}

impl Capability for SessionClose {
    type Provider = Vm;
    const NAME: &'static str = "session.close";
    const DESCRIPTION: &'static str = "End a VM and delete its files.";
    const EFFECT: EffectKind = EffectKind::ExternalWrite;
    const RISK: RiskLevel = RiskLevel::Low;
    type Input = VmInput;
    type Needs = SessionNeeds;
    type Error = VmError;
    fn run(input: VmInput, needs: SessionNeeds, out: &mut Stdout) -> Result<(), VmError> {
        let vm = vm(&input.profile, &input.name)?;
        say(out, &sessions::close(&runner(needs), &vm)?)
    }
}

#[allow(unsafe_code)]
mod export {
    dekopon_provider_sdk::export!(super::Vm);
}

#[cfg(test)]
mod tests;
