//! Every way a call can fail, with the sentence and exit status an agent gets.

use crate::STDERR;
use crate::command::MAX_BYTES;
use crate::copy::LIMIT;
use dekopon_provider_sdk::asset::AssetError;
use dekopon_provider_sdk::provider::endpoint::InvalidBase;
use dekopon_provider_sdk::provider::workspace::{Failure as Cause, QuotaRefusal, StorageError};
use dekopon_provider_sdk::provider::{Code, Failure, HttpBuildError, HttpError, HttpErrorCode};
use serde::Deserialize;
use std::borrow::Cow;
use std::fmt;
use std::num::NonZeroU8;
use std::string::FromUtf8Error;

/// Exit status when `ssh` or `scp` itself failed, as OpenSSH has it.
const FAILED: u8 = 255;
/// Exit status when there is no room for the VM: `EX_TEMPFAIL` of sysexits.
const NO_ROOM: u8 = 75;

/// What the runner was asked to do.
#[derive(Clone, Copy, Debug)]
pub enum Doing {
    Run,
    CopyIn,
    CopyOut,
    /// A listing, a stop or a close.
    Session,
}

impl Doing {
    const fn word(self) -> &'static str {
        match self {
            Self::Run | Self::Session => "ssh",
            Self::CopyIn | Self::CopyOut => "scp",
        }
    }

    /// What to say when it may have happened though no answer says so. `None` where doing it
    /// again does no harm.
    const fn unsure(self) -> Option<&'static str> {
        match self {
            Self::Run => Some("the command may have run"),
            Self::CopyIn => Some("the file may have been copied"),
            Self::CopyOut | Self::Session => None,
        }
    }
}

/// Whether the runner can have the request although the broker got no answer.
const fn may_have_arrived(code: HttpErrorCode) -> bool {
    match code {
        HttpErrorCode::Timeout
        | HttpErrorCode::Protocol
        | HttpErrorCode::ResponseTooLarge
        | HttpErrorCode::Internal => true,
        HttpErrorCode::InvalidMethod
        | HttpErrorCode::InvalidUri
        | HttpErrorCode::InvalidHeader
        | HttpErrorCode::RequestTooLarge
        | HttpErrorCode::Denied
        | HttpErrorCode::HostCallLimit
        | HttpErrorCode::Dns
        | HttpErrorCode::Connect
        | HttpErrorCode::Tls => false,
    }
}

/// A login that is missing, or that did not sign the VM in.
#[derive(Debug, Deserialize)]
pub struct Unmet {
    name: String,
    code: String,
    retryable: bool,
    /// What the site answered, if it did.
    status: Option<u16>,
    /// The runner's words or, for a site that refused, up to 4 KiB of the site's own.
    message: Option<String>,
}

impl Unmet {
    /// The slot, what happened and what to do, and then the words, on one line.
    fn line(&self) -> (String, String) {
        let mut told = format!("\n  {}: {}", self.name, self.code.replace('_', " "));
        if let Some(status) = self.status {
            told.push_str(&format!(" (status {status})"));
        }
        if self.retryable {
            told.push_str("; run the same command again, it brings a new login");
        } else if self.code == "missing" {
            // Only the broker knows which logins the chat has, so this holds with one and with none.
            told.push_str(&format!(
                "; add --precondition {}=LOGIN@SITE, with a login that ssh --help lists; if it lists none for this, ask the operator",
                self.name
            ));
        } else {
            told.push_str("; don't run the same command again");
        }
        let mut words = String::new();
        for word in self.message.iter().flat_map(|text| text.split_whitespace()) {
            words.push_str(if words.is_empty() { ": " } else { " " });
            words.push_str(word);
        }
        (told, words)
    }
}

/// A line for each slot. The words share what `room` the rest leaves, so none pushes out a slot.
fn unmet_lines(unmet: &[Unmet], room: usize) -> String {
    let lines: Vec<_> = unmet.iter().map(Unmet::line).collect();
    let told: usize = lines.iter().map(|(told, _)| told.len()).sum();
    let mut room = room.saturating_sub(told);
    let mut text = String::new();
    for (left, (told, words)) in (1..=lines.len()).rev().zip(&lines) {
        let words = shortened(words, room / left);
        room -= words.len();
        text.push_str(told);
        text.push_str(&words);
    }
    text
}

/// `text`, or as much of its start as fits in `room` bytes with a mark that it was cut.
fn shortened(text: &str, room: usize) -> Cow<'_, str> {
    const CUT: &str = "…";
    if text.len() <= room {
        return text.into();
    }
    match room.checked_sub(CUT.len()) {
        Some(room) => format!("{}{CUT}", &text[..text.floor_char_boundary(room)]).into(),
        None => "".into(),
    }
}

/// Why a call failed. The provider never sees a credential, so none can be here.
#[derive(Debug)]
pub enum VmError {
    /// Input that fits the schema and no VM, command or path.
    Input(&'static str),
    Stdin(std::io::Error),
    StdinTooLong,
    StdinNotText(FromUtf8Error),
    Json(serde_json::Error),
    Base(InvalidBase),
    Request(HttpBuildError),
    /// The broker could not carry the request, or got no answer to it.
    Http {
        doing: Doing,
        cause: HttpError,
    },
    /// The runner refused the login the broker sent.
    Unauthorized {
        doing: Doing,
        reason: String,
    },
    /// The memory, the caller's own limit or the disks are full.
    NoRoom {
        doing: Doing,
        message: String,
    },
    Refused {
        doing: Doing,
        reason: String,
        message: Option<String>,
        unmet: Vec<Unmet>,
    },
    /// The runner says that it doesn't know how the command or the copy ended.
    Unknown {
        doing: Doing,
        message: String,
    },
    /// A listing, a stop or a close the runner refused.
    Session(String),
    /// An answer outside the runner's contract.
    Unexpected {
        doing: Doing,
        status: u16,
        body: String,
    },
    /// The command ended with this status.
    Exited {
        status: NonZeroU8,
        stderr: String,
    },
    ExitCode(i32),
    NoWorkspace,
    Workspace(StorageError),
    Asset(AssetError),
    TooLarge {
        bytes: u64,
    },
    Directory {
        vm: String,
        path: String,
    },
    /// A file's length or SHA-256 is not what the runner said.
    Damaged,
    OutputClosed(std::io::Error),
}

impl fmt::Display for VmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Input(what) => write!(f, "ssh: {what}"),
            Self::Stdin(cause) => write!(f, "ssh: not run: stdin could not be read: {cause}"),
            Self::StdinTooLong => write!(
                f,
                "ssh: not run: stdin and the command may have {MAX_BYTES} bytes together; copy the file in with scp"
            ),
            Self::StdinNotText(cause) => write!(
                f,
                "ssh: not run: stdin must be UTF-8 text; copy the file in with scp ({cause})"
            ),
            Self::Json(cause) => write!(f, "ssh: the runner's answer makes no sense here: {cause}"),
            Self::Base(cause) => write!(f, "ssh: the operator's baseUrl is wrong: {cause}"),
            Self::Request(cause) => write!(f, "ssh: {cause}"),
            // The host's own reason, such as an expired login's slot.
            Self::Http {
                doing,
                cause:
                    HttpError {
                        code: HttpErrorCode::Denied,
                        message,
                    },
            } => write!(
                f,
                "{}: the broker did not send the request: {message}",
                doing.word()
            ),
            Self::Http { doing, cause } => {
                let word = doing.word();
                match doing.unsure() {
                    _ if !may_have_arrived(cause.code) => {
                        write!(f, "{word}: the request did not reach the runner: {cause}")
                    }
                    Some(unsure) => write!(
                        f,
                        "{word}: {unsure}: the runner's answer did not arrive ({cause}); look before you repeat it"
                    ),
                    None => write!(f, "{word}: the runner's answer did not arrive: {cause}"),
                }
            }
            Self::Unauthorized { doing, reason } => write!(
                f,
                "{}: the runner refused the login ({reason}); the operator has to fix it",
                doing.word()
            ),
            Self::NoRoom { doing, message } => write!(f, "{}: {message}", doing.word()),
            Self::Session(message) => write!(f, "ssh: {message}"),
            Self::Refused {
                doing,
                reason,
                message,
                unmet,
            } => {
                let mut told = String::from(match doing {
                    Doing::Run | Doing::Session => "ssh: not run: ",
                    Doing::CopyIn | Doing::CopyOut => "scp: not copied: ",
                });
                match message {
                    Some(message) => told.push_str(message),
                    None => told.push_str(&reason.replace('_', " ")),
                }
                // The SDK's newline takes the last byte.
                let room = (STDERR - 1).saturating_sub(told.len());
                write!(f, "{told}{}", unmet_lines(unmet, room))
            }
            Self::Unknown { doing, message } => match doing.unsure() {
                Some(unsure) => write!(f, "{}: {unsure}: {message}", doing.word()),
                None => write!(f, "{}: {message}", doing.word()),
            },
            Self::Unexpected {
                doing,
                status,
                body,
            } => {
                write!(f, "{}: ", doing.word())?;
                // A 4xx refuses. Anything else, such as a proxy's 502, can follow a command that ran.
                if let Some(unsure) = doing.unsure()
                    && !(400..500).contains(status)
                {
                    write!(f, "{unsure}: ")?;
                }
                write!(f, "the runner answered {status}")?;
                if body.trim().is_empty() {
                    Ok(())
                } else {
                    write!(f, ": {}", body.trim())
                }
            }
            // The SDK ends the message with a newline of its own.
            Self::Exited { stderr, .. } => f.write_str(stderr.strip_suffix('\n').unwrap_or(stderr)),
            Self::ExitCode(code) => write!(f, "ssh: the runner gave an exit code of {code}"),
            Self::NoWorkspace => f.write_str(
                "scp: there is no workspace here. `scp VM:PATH`, without the `.`, attaches the file for the chat; `scp chat-asset:N VM:PATH` copies a chat file in",
            ),
            Self::Workspace(StorageError { path, failure }) => {
                // The host answers with the path from the workspace's root.
                let path = path.trim_start_matches('/');
                write!(f, "scp: {path} in the workspace: ")?;
                f.write_str(match failure {
                    Cause::NotFound => "there is no such file or directory",
                    Cause::AlreadyExists => "it already exists",
                    Cause::InvalidPath => "this is not a path here; leave out `.` and `..`",
                    Cause::NameTooLong => "the name is too long",
                    Cause::NotADirectory => "a part of the path is a file",
                    Cause::IsADirectory => "it is a directory; scp copies one file",
                    Cause::NotEmpty => "the directory is not empty",
                    Cause::PermissionDenied => "it is read-only here",
                    Cause::Closed => "the file was already closed",
                    Cause::Io => "the workspace failed",
                    Cause::Changed => "it changed meanwhile",
                    Cause::QuotaExceeded(QuotaRefusal {
                        used,
                        cap,
                        requested,
                        ..
                    }) => {
                        return write!(
                            f,
                            "no room: {used} of {cap} is used and this needs {requested}; delete files first"
                        );
                    }
                })
            }
            Self::Asset(cause) => write!(f, "scp: the chat file: {cause}"),
            Self::TooLarge { bytes } => write!(
                f,
                "scp: the file has {bytes} bytes and scp carries {LIMIT} (8 MiB); split or shrink it"
            ),
            Self::Directory { vm, path } => write!(
                f,
                "scp: {path} is a directory; scp copies one file. `ssh {vm} -- ls '{}'` lists it",
                path.replace('\'', r"'\''")
            ),
            Self::Damaged => f.write_str(
                "scp: the file arrived damaged and was thrown away; run the same scp again",
            ),
            Self::OutputClosed(cause) => write!(f, "ssh: stdout: {cause}"),
        }
    }
}

impl Failure for VmError {
    fn code(&self) -> Code {
        const fn failed(name: &'static str) -> Code {
            Code::new(name).exiting(FAILED)
        }
        match self {
            Self::Input(_) => Code::INVALID_INPUT,
            Self::Stdin(_) => failed("stdin-failed"),
            Self::StdinTooLong => failed("stdin-too-long"),
            Self::StdinNotText(_) => failed("stdin-not-text"),
            Self::Json(_) | Self::Unexpected { .. } | Self::ExitCode(_) => {
                failed("vm-unexpected-answer")
            }
            Self::Base(_) => failed("invalid-settings"),
            Self::Request(_) => failed("invalid-request"),
            Self::Http { .. } => failed("vm-unreachable"),
            Self::Unauthorized { .. } => failed("vm-unauthorized"),
            Self::NoRoom { .. } => Code::new("vm-no-room").exiting(NO_ROOM),
            Self::Refused { .. } => failed("vm-refused"),
            Self::Unknown { .. } => failed("vm-unknown"),
            Self::Session(_) => failed("vm-session"),
            Self::Exited { status, .. } => Code::new("command-failed").exiting(status.get()),
            Self::NoWorkspace => failed("no-workspace"),
            Self::Workspace(_) => failed("workspace-failed"),
            Self::Asset(_) => failed("asset-failed"),
            Self::TooLarge { .. } => failed("file-too-large"),
            Self::Directory { .. } => failed("is-a-directory"),
            Self::Damaged => failed("copy-damaged"),
            Self::OutputClosed(_) => failed("output-closed"),
        }
    }
}
