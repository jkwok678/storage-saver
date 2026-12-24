//! Finding the Claude and Cursor CLIs and running them with a timeout.

use std::env;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use crate::platform;

/// Whether a timed CLI command should be tracked in a process tree (Job Object on Windows) or
/// spawned as a single untracked process so browser tabs it opens survive after login finishes.
#[derive(Clone, Copy)]
pub(super) enum ProcessScope {
    Tree,
    Single,
}

/// Run `cmd` to completion like `Command::output`, killing it if it outlives `timeout`.
pub(super) fn output_with_timeout(
    cmd: &mut Command,
    timeout: Duration,
    scope: ProcessScope,
) -> std::io::Result<Output> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let (mut child, handle) = match scope {
        ProcessScope::Tree => {
            let (child, handle) = platform::spawn_tracked(cmd)?;
            (child, Some(handle))
        }
        ProcessScope::Single => (cmd.spawn()?, None),
    };
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            if let Some(handle) = &handle {
                platform::terminate(handle);
            }
            let _ = child.kill();
            let _ = child.wait();
            if let Some(handle) = handle {
                platform::release_child(handle);
            }
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "Timed out waiting for the CLI to respond",
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    if let Some(handle) = handle {
        platform::release_child(handle);
    }
    Ok(Output {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    })
}

fn augmented_path() -> OsString {
    merge_path(platform::cli_search_dirs(), env::var_os("PATH").as_deref())
}

pub(super) fn merge_path(mut dirs: Vec<PathBuf>, existing: Option<&OsStr>) -> OsString {
    if let Some(existing) = existing {
        for part in env::split_paths(existing) {
            if !part.as_os_str().is_empty() && !dirs.contains(&part) {
                dirs.push(part);
            }
        }
    }
    env::join_paths(&dirs)
        .or_else(|_| {
            // On Windows, a PATH entry containing `"` makes `join_paths` fail; drop only the bad
            // entries instead of wiping the whole `PATH`.
            let clean: Vec<PathBuf> = dirs
                .into_iter()
                .filter(|dir| env::join_paths([dir]).is_ok())
                .collect();
            env::join_paths(clean)
        })
        .unwrap_or_else(|_| existing.map(OsStr::to_os_string).unwrap_or_default())
}

pub(super) fn find_binary(names: &[&str]) -> Option<PathBuf> {
    let path_var = augmented_path();
    for name in names {
        for dir in env::split_paths(&path_var) {
            for extension in platform::CLI_EXTENSIONS {
                let candidate = dir.join(format!("{name}{extension}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

pub(super) fn command_with_env(binary: &Path) -> Command {
    let mut cmd = Command::new(binary);
    platform::prepare_command(&mut cmd);
    cmd.env("PATH", augmented_path());
    cmd.env("NO_COLOR", "1");
    cmd.env("TERM", "dumb");
    cmd
}
