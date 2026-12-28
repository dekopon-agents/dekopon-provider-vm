//! `scp`: one file into a VM, or out of it to the workspace or the chat.

use crate::command::{MAX_PATH, file_name};
use crate::failure::{Doing, VmError};
use crate::vm::{Runner, VmName, is_asset, refusal};
use dekopon_provider_sdk::asset::{self, Encoding};
use dekopon_provider_sdk::provider::workspace::{EntryKind, StageFrom, StagedFile};
use dekopon_provider_sdk::provider::{
    Assets, Header, Part, Storage, StreamedRequest, StreamedResponse, Workspace, method,
};
use sha2::{Digest, Sha256};

/// The largest file one copy carries.
pub(crate) const LIMIT: u64 = 8 * 1024 * 1024;
const CHUNK: usize = 65_536;

const TYPES: [(&str, &str); 20] = [
    (".mp4", "video/mp4"),
    (".mp3", "audio/mpeg"),
    (".wav", "audio/wav"),
    (".ogg", "audio/ogg"),
    (".opus", "audio/ogg"),
    (".m4a", "audio/mp4"),
    (".aac", "audio/aac"),
    (".flac", "audio/flac"),
    (".png", "image/png"),
    (".jpg", "image/jpeg"),
    (".jpeg", "image/jpeg"),
    (".gif", "image/gif"),
    (".txt", "text/plain"),
    (".csv", "text/csv"),
    (".md", "text/markdown"),
    (".json", "application/json"),
    (".html", "text/html"),
    (".pdf", "application/pdf"),
    (
        ".xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ),
    (
        ".docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    ),
];

pub(crate) fn content_type(name: &str) -> &'static str {
    let name = name.to_ascii_lowercase();
    TYPES
        .iter()
        .find(|(extension, _)| name.ends_with(extension))
        .map_or("application/octet-stream", |(_, content_type)| content_type)
}

/// Where a copy's bytes are on this side; `None` for the workspace where there is none.
pub(crate) struct Here {
    pub(crate) assets: Assets,
    pub(crate) workspace: Option<Storage<Workspace>>,
}

impl Here {
    fn workspace(&self) -> Result<&Storage<Workspace>, VmError> {
        self.workspace.as_ref().ok_or(VmError::NoWorkspace)
    }
}

/// Copies `from` to `path` in the VM and returns the line that says so.
pub(crate) fn copy_in(
    runner: &Runner,
    here: &Here,
    from: &str,
    vm: &VmName,
    path: &str,
) -> Result<String, VmError> {
    checked(path)?;
    let request = |body| -> Result<StreamedRequest<'_>, VmError> {
        let request = runner.request(method::PUT, &vm.file_route(path))?;
        Ok(StreamedRequest {
            method: request.method,
            uri: request.uri,
            headers: vec![
                Header::text("content-type", "application/octet-stream")
                    .map_err(VmError::Request)?,
            ],
            body,
        })
    };
    let response = if is_asset(from) {
        let file = here.assets.open(from).map_err(VmError::Asset)?;
        let info = file.info();
        // Base64 stores four bytes for three, up to two of them padding.
        let bytes = info.stored_bytes.map(|stored| match info.encoding {
            Encoding::Identity => stored,
            Encoding::Base64 => (stored / 4 * 3).saturating_sub(2),
        });
        fits(bytes.unwrap_or(0))?;
        runner
            .http
            .stream(request(vec![Part::asset(&file, Encoding::Identity)])?)
    } else {
        let file = read(here.workspace()?, from)?;
        runner.http.stream(request(vec![Part::literal(file)])?)
    }
    .map_err(|cause| VmError::Http {
        doing: Doing::CopyIn,
        cause,
    })?;
    if response.status != 204 {
        return Err(refused(&response, vm, Doing::CopyIn));
    }
    Ok(format!("copied {from} to {vm}:{path}\n"))
}

/// Copies `path` out of the VM to `to` in the workspace, or attaches it for the chat, and returns
/// the line that says so.
pub(crate) fn copy_out(
    runner: &Runner,
    here: &Here,
    vm: &VmName,
    path: &str,
    to: Option<&str>,
) -> Result<String, VmError> {
    checked(path)?;
    let name = file_name(path);
    // The way in is opened first, so a place that takes no file is refused before the copy starts.
    let sink = match to {
        Some(to) => {
            let workspace = here.workspace()?;
            let to = target(workspace, to, name)?;
            let file = workspace
                .stage(&to, StageFrom::Empty)
                .map_err(VmError::Workspace)?;
            Sink::File { file, to }
        }
        None => {
            let content_type = content_type(name);
            let writer = here
                .assets
                .allocate(content_type, Encoding::Identity)
                .map_err(VmError::Asset)?;
            Sink::Chat {
                writer,
                content_type,
            }
        }
    };
    let request = runner.request(method::GET, &vm.file_route(path))?;
    let response = runner
        .http
        .stream(StreamedRequest {
            method: request.method,
            uri: request.uri,
            headers: request.headers,
            body: Vec::new(),
        })
        .map_err(|cause| VmError::Http {
            doing: Doing::CopyOut,
            cause,
        })?;
    if response.status != 200 {
        return Err(refused(&response, vm, Doing::CopyOut));
    }
    // A directory answers with its listing; a file is an octet stream whatever it holds.
    if header(&response, "content-type").is_some_and(|kind| kind.starts_with("application/json")) {
        return Err(VmError::Directory {
            vm: vm.to_string(),
            path: path.to_owned(),
        });
    }
    let (Some(bytes), Some(sha256)) = (
        header(&response, "content-length").and_then(|length| length.parse::<u64>().ok()),
        header(&response, "sha256"),
    ) else {
        return Err(VmError::Unexpected {
            doing: Doing::CopyOut,
            status: response.status,
            body: "a file without its length and SHA-256".to_owned(),
        });
    };
    fits(bytes)?;
    let mut buffer = vec![0; CHUNK];
    let mut copied = 0;
    let mut digest = Sha256::new();
    loop {
        let read = response.body.read(&mut buffer).map_err(VmError::Asset)?;
        let chunk = &buffer[..read];
        if chunk.is_empty() {
            break;
        }
        digest.update(chunk);
        sink.write(copied, chunk)?;
        copied += chunk.len() as u64;
    }
    if copied != bytes || !sha256.eq_ignore_ascii_case(&hex::encode(digest.finalize())) {
        return Err(VmError::Damaged);
    }
    match sink {
        Sink::File { file, to } => {
            file.publish().map_err(VmError::Workspace)?;
            Ok(format!("copied {vm}:{path} to {to}, {bytes} bytes\n"))
        }
        Sink::Chat {
            writer,
            content_type,
        } => {
            here.assets.attach(writer).map_err(VmError::Asset)?;
            Ok(format!(
                "attached {name} for the chat: {content_type}, {bytes} bytes; `asset send` sends it\n"
            ))
        }
    }
}

/// Where a file that comes out goes. Neither replaces anything until all of it is here.
enum Sink {
    File {
        file: StagedFile,
        to: String,
    },
    Chat {
        writer: asset::Writer,
        content_type: &'static str,
    },
}

impl Sink {
    fn write(&self, offset: u64, bytes: &[u8]) -> Result<(), VmError> {
        match self {
            Self::File { file, .. } => file.write_at(offset, bytes).map_err(VmError::Workspace),
            Self::Chat { writer, .. } => writer.write_all(bytes).map_err(VmError::Asset),
        }
    }
}

/// `to` itself, or `name` inside it when it is a directory.
fn target(workspace: &Storage<Workspace>, to: &str, name: &str) -> Result<String, VmError> {
    let to = here_path(to);
    if to.is_empty() || to.ends_with('/') {
        return Ok(format!("{to}{name}"));
    }
    let entry = workspace.stat(to).map_err(VmError::Workspace)?;
    Ok(match entry.map(|entry| entry.kind) {
        Some(EntryKind::Directory) => format!("{to}/{name}"),
        Some(EntryKind::File) | None => to.to_owned(),
    })
}

/// The workspace takes no `.` in a path, and a person types `.` and `./name`.
fn here_path(path: &str) -> &str {
    if path == "." {
        ""
    } else {
        path.strip_prefix("./").unwrap_or(path)
    }
}

fn read(workspace: &Storage<Workspace>, from: &str) -> Result<Vec<u8>, VmError> {
    let file = workspace
        .open(here_path(from))
        .map_err(VmError::Workspace)?;
    let bytes = file.stat().map_err(VmError::Workspace)?.size;
    fits(bytes)?;
    let mut contents = Vec::new();
    loop {
        let chunk = file
            .read_at(contents.len() as u64, CHUNK as u32)
            .map_err(VmError::Workspace)?;
        if chunk.is_empty() {
            return Ok(contents);
        }
        contents.extend_from_slice(&chunk);
    }
}

fn fits(bytes: u64) -> Result<(), VmError> {
    if bytes > LIMIT {
        return Err(VmError::TooLarge { bytes });
    }
    Ok(())
}

fn checked(path: &str) -> Result<(), VmError> {
    if path.is_empty() || path.len() > MAX_PATH || path.contains('\0') {
        return Err(VmError::Input("a file's path has 1 to 4096 bytes"));
    }
    Ok(())
}

fn header<'a>(response: &'a StreamedResponse, name: &str) -> Option<&'a str> {
    response
        .headers
        .iter()
        .find(|header| header.name.eq_ignore_ascii_case(name))
        .and_then(|header| std::str::from_utf8(&header.value).ok())
}

fn refused(response: &StreamedResponse, vm: &VmName, doing: Doing) -> VmError {
    let mut body = vec![0; CHUNK];
    let mut length = 0;
    loop {
        match response.body.read(&mut body[length..]) {
            Ok(0) => return refusal(response.status, &body[..length], vm, doing),
            Ok(read) => length += read,
            Err(cause) => return VmError::Asset(cause),
        }
    }
}
