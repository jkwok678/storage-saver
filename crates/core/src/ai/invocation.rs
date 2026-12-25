//! The Claude CLI's arguments, and how the prompts reach it.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ChildStdin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::platform;

/// How the prompts are handed to the CLI.
pub(super) enum PromptMode<'a> {
    /// Both prompts and the settings are arguments.
    Argv { settings: &'a str },
    /// The system prompt and settings are read from files and the conversation from stdin, which
    /// keeps the command line short. Windows caps it far below what a prompt needs.
    Stdin {
        system_file: &'a Path,
        settings_file: &'a Path,
    },
}

pub(super) struct Invocation {
    pub(super) args: Vec<OsString>,
    pub(super) stdin: Option<String>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn claude_invocation(
    mode: PromptMode,
    system: &str,
    conversation: &str,
    home_dir: &str,
    work_dir: &str,
    extra_dirs: &[String],
    model: Option<&str>,
    effort: Option<&str>,
) -> Invocation {
    let mut args: Vec<OsString> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--no-session-persistence",
        // The user's own setup would bring in CLAUDE.md, hooks, and MCP tools such as mail.
        "--safe-mode",
        "--tools",
        "Read,Glob,Grep",
        "--allowedTools",
        "Read,Glob,Grep",
        "--permission-prompts",
        "none",
    ]
    .map(OsString::from)
    .into();
    match &mode {
        PromptMode::Argv { settings } => {
            args.extend(["--settings".into(), settings.into()]);
            args.extend(["--system-prompt".into(), system.into()]);
        }
        PromptMode::Stdin {
            system_file,
            settings_file,
        } => {
            args.extend(["--settings".into(), (*settings_file).into()]);
            args.extend(["--system-prompt-file".into(), (*system_file).into()]);
        }
    }
    append_add_dirs(&mut args, home_dir, work_dir, extra_dirs);
    if let Some(model) = model {
        args.extend(["--model".into(), model.into()]);
    }
    if let Some(effort) = effort {
        args.extend(["--effort".into(), effort.into()]);
    }
    let stdin = match mode {
        PromptMode::Argv { .. } => {
            args.extend(["--".into(), conversation.into()]);
            None
        }
        PromptMode::Stdin { .. } => Some(conversation.to_owned()),
    };
    Invocation { args, stdin }
}

pub(super) fn cursor_invocation(
    prompt_via_stdin: bool,
    combined: &str,
    workspace: &Path,
    home_dir: &str,
    work_dir: &str,
    extra_dirs: &[String],
    model: Option<&str>,
) -> Invocation {
    let mut args: Vec<OsString> = [
        "-p",
        "--output-format",
        "stream-json",
        "--stream-partial-output",
        "--mode",
        "ask",
        "--trust",
    ]
    .map(OsString::from)
    .into();
    args.extend(["--workspace".into(), workspace.into()]);
    append_add_dirs(&mut args, home_dir, work_dir, extra_dirs);
    if let Some(model) = model {
        args.extend(["--model".into(), model.into()]);
    }
    let stdin = if prompt_via_stdin {
        Some(combined.to_owned())
    } else {
        args.extend(["--".into(), combined.into()]);
        None
    };
    Invocation { args, stdin }
}

fn append_add_dirs(
    args: &mut Vec<OsString>,
    home_dir: &str,
    work_dir: &str,
    extra_dirs: &[String],
) {
    let mut added: Vec<&str> = Vec::new();
    for dir in std::iter::once(home_dir)
        .chain(std::iter::once(work_dir))
        .chain(extra_dirs.iter().map(String::as_str))
    {
        if dir.is_empty() {
            continue;
        }
        let path = Path::new(dir);
        if added
            .iter()
            .any(|seen| platform::paths_equal(path, Path::new(seen)))
        {
            continue;
        }
        added.push(dir);
        args.extend(["--add-dir".into(), dir.into()]);
    }
}

/// Write `text` to the child's stdin on a thread, then close it. The child may exit without
/// reading everything, so a failed write is not an error.
pub(super) fn feed_stdin(stdin: ChildStdin, text: String) {
    std::thread::spawn(move || {
        let mut stdin = stdin;
        let _ = stdin.write_all(text.as_bytes());
    });
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_path(kind: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    std::env::temp_dir().join(format!(
        "storage-saver-{kind}-{}-{}-{nanos}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ))
}

/// Folders of its own for one Cursor run, removed when dropped. The user's config would bring in
/// their permissions, and a workspace in their folders would bring in rules found there.
pub(super) struct CursorHome {
    root: PathBuf,
}

impl CursorHome {
    pub(super) fn create(config: &str) -> std::io::Result<Self> {
        let root = temp_path("cursor");
        // Fails if the folder exists, so nobody else can have prepared it.
        fs::create_dir(&root)?;
        let home = Self { root };
        for dir in [home.config_dir(), home.data_dir(), home.workspace()] {
            fs::create_dir(dir)?;
        }
        fs::write(home.config_dir().join("cli-config.json"), config)?;
        Ok(home)
    }

    pub(super) fn config_dir(&self) -> PathBuf {
        self.root.join("config")
    }

    pub(super) fn data_dir(&self) -> PathBuf {
        self.root.join("data")
    }

    pub(super) fn workspace(&self) -> PathBuf {
        self.root.join("workspace")
    }
}

impl Drop for CursorHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A temp file holding the system prompt, removed when dropped.
pub(super) struct TempPromptFile {
    path: PathBuf,
}

impl TempPromptFile {
    pub(super) fn create(contents: &str) -> std::io::Result<Self> {
        let path = temp_path("prompt").with_extension("txt");
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let guard = Self { path };
        file.write_all(contents.as_bytes())?;
        Ok(guard)
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempPromptFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: &[OsString]) -> Vec<&str> {
        args.iter().map(|a| a.to_str().unwrap()).collect()
    }

    #[test]
    fn argv_mode_keeps_the_prompts_as_arguments() {
        let inv = claude_invocation(
            PromptMode::Argv { settings: "{}" },
            "SYS\nprompt",
            "question",
            "/Users/me",
            "/Users/me/work",
            &[],
            Some("opus"),
            Some("high"),
        );
        assert_eq!(inv.stdin, None);
        assert_eq!(
            strings(&inv.args),
            [
                "-p",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
                "--no-session-persistence",
                "--safe-mode",
                "--tools",
                "Read,Glob,Grep",
                "--allowedTools",
                "Read,Glob,Grep",
                "--permission-prompts",
                "none",
                "--settings",
                "{}",
                "--system-prompt",
                "SYS\nprompt",
                "--add-dir",
                "/Users/me",
                "--add-dir",
                "/Users/me/work",
                "--model",
                "opus",
                "--effort",
                "high",
                "--",
                "question",
            ]
        );
    }

    #[test]
    fn argv_mode_skips_a_repeated_work_dir_and_unset_options() {
        let inv = claude_invocation(
            PromptMode::Argv { settings: "{}" },
            "s",
            "q",
            "/h",
            "/h",
            &[],
            None,
            None,
        );
        assert_eq!(
            &strings(&inv.args)[13..],
            [
                "--settings",
                "{}",
                "--system-prompt",
                "s",
                "--add-dir",
                "/h",
                "--",
                "q"
            ]
        );
    }

    #[test]
    fn stdin_mode_keeps_the_command_line_short_and_single_line() {
        let big = "line of prompt text\n".repeat(3000);
        assert!(big.len() > 50_000);
        let file = Path::new("C:\\Users\\me\\AppData\\Local\\Temp\\prompt.txt");
        let inv = claude_invocation(
            PromptMode::Stdin {
                system_file: file,
                settings_file: file,
            },
            &big,
            &big,
            "C:\\Users\\me",
            "C:\\Users\\me\\work",
            &[],
            Some("opus"),
            Some("high"),
        );
        for arg in &inv.args {
            let arg = arg.to_str().unwrap();
            assert!(!arg.contains('\n') && !arg.contains('\r'));
            assert!(arg.len() <= 1024);
        }
        let args = strings(&inv.args);
        assert!(args.contains(&"--system-prompt-file"));
        assert!(!args.contains(&"--system-prompt"));
        assert!(!args.contains(&"--"));
        assert_eq!(inv.stdin.as_deref(), Some(big.as_str()));
    }

    #[test]
    fn temp_prompt_file_is_removed_on_drop() {
        let file = TempPromptFile::create("hello").unwrap();
        let path = file.path().to_path_buf();
        assert_eq!(fs::read_to_string(&path).unwrap(), "hello");
        drop(file);
        assert!(!path.exists());
    }

    #[test]
    fn cursor_home_holds_the_config_and_is_removed_on_drop() {
        let home = CursorHome::create("{}").unwrap();
        let config = home.config_dir().join("cli-config.json");
        assert_eq!(fs::read_to_string(&config).unwrap(), "{}");
        assert!(home.workspace().is_dir() && home.data_dir().is_dir());
        drop(home);
        assert!(!config.exists());
    }

    #[test]
    fn temp_prompt_files_get_distinct_paths() {
        let a = TempPromptFile::create("a").unwrap();
        let b = TempPromptFile::create("b").unwrap();
        assert_ne!(a.path(), b.path());
    }

    #[test]
    fn cursor_argv_mode_keeps_the_prompt_as_an_argument() {
        let inv = cursor_invocation(
            false,
            "SYS\n\n---\n\nquestion",
            Path::new("/tmp/empty"),
            "/Users/me",
            "/Users/me/work",
            &[],
            Some("auto"),
        );
        assert_eq!(inv.stdin, None);
        assert_eq!(
            strings(&inv.args),
            [
                "-p",
                "--output-format",
                "stream-json",
                "--stream-partial-output",
                "--mode",
                "ask",
                "--trust",
                "--workspace",
                "/tmp/empty",
                "--add-dir",
                "/Users/me",
                "--add-dir",
                "/Users/me/work",
                "--model",
                "auto",
                "--",
                "SYS\n\n---\n\nquestion",
            ]
        );
    }

    #[test]
    fn cursor_argv_mode_skips_repeated_work_dir_and_unset_model() {
        let inv = cursor_invocation(
            false,
            "combined",
            Path::new("/tmp/empty"),
            "/h",
            "/h",
            &[],
            None,
        );
        assert_eq!(
            strings(&inv.args),
            [
                "-p",
                "--output-format",
                "stream-json",
                "--stream-partial-output",
                "--mode",
                "ask",
                "--trust",
                "--workspace",
                "/tmp/empty",
                "--add-dir",
                "/h",
                "--",
                "combined",
            ]
        );
    }

    #[test]
    fn cursor_stdin_mode_keeps_the_command_line_short_and_single_line() {
        let big = "line of prompt text\n".repeat(3000);
        assert!(big.len() > 50_000);
        let inv = cursor_invocation(
            true,
            &big,
            Path::new("C:\\Temp\\empty"),
            "C:\\Users\\me",
            "C:\\Users\\me\\work",
            &[],
            Some("gpt-5"),
        );
        for arg in &inv.args {
            let arg = arg.to_str().unwrap();
            assert!(!arg.contains('\n') && !arg.contains('\r'));
            assert!(arg.len() <= 1024);
        }
        let args = strings(&inv.args);
        assert!(!args.contains(&"--"));
        assert!(args.contains(&"--add-dir"));
        assert!(args.contains(&"--model"));
        assert_eq!(inv.stdin.as_deref(), Some(big.as_str()));
    }

    #[test]
    fn extra_dirs_are_appended_and_deduplicated() {
        let extras = vec![
            String::new(),
            "/Users/me".into(),
            "/Users/me/work".into(),
            "/private/tmp".into(),
            "/private/tmp".into(),
            "/private/tmp/claude-501".into(),
        ];

        let claude = claude_invocation(
            PromptMode::Argv { settings: "{}" },
            "s",
            "q",
            "/Users/me",
            "/Users/me/work",
            &extras,
            None,
            None,
        );
        let add_dirs = |args: &[OsString]| -> Vec<String> {
            let args = strings(args);
            args.windows(2)
                .filter(|w| w[0] == "--add-dir")
                .map(|w| w[1].to_string())
                .collect()
        };
        assert_eq!(
            add_dirs(&claude.args),
            vec![
                "/Users/me",
                "/Users/me/work",
                "/private/tmp",
                "/private/tmp/claude-501",
            ]
        );

        let cursor = cursor_invocation(
            false,
            "combined",
            Path::new("/tmp/empty"),
            "/Users/me",
            "/Users/me/work",
            &extras,
            None,
        );
        assert_eq!(
            add_dirs(&cursor.args),
            vec![
                "/Users/me",
                "/Users/me/work",
                "/private/tmp",
                "/private/tmp/claude-501",
            ]
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_case_insensitive_home_and_work_dir_dedup() {
        let extras = vec![
            String::new(),
            "c:\\USERS\\me".into(),
            "C:\\Users\\Me\\Work".into(),
            "C:\\Users\\Me\\AppData\\Local\\Temp".into(),
            "c:\\users\\me\\appdata\\local\\temp".into(),
        ];
        let claude = claude_invocation(
            PromptMode::Stdin {
                system_file: Path::new("C:\\Temp\\prompt.txt"),
                settings_file: Path::new("C:\\Temp\\settings.txt"),
            },
            "s",
            "q",
            "C:\\Users\\Me",
            "c:\\users\\me",
            &extras,
            None,
            None,
        );
        let claude_args = strings(&claude.args);
        assert_eq!(
            claude_args
                .iter()
                .filter(|&&arg| arg == "--add-dir")
                .count(),
            3
        );

        let cursor = cursor_invocation(
            true,
            "combined",
            Path::new("C:\\Temp\\empty"),
            "C:\\Users\\Me",
            "c:\\users\\me",
            &extras,
            None,
        );
        let cursor_args = strings(&cursor.args);
        assert_eq!(
            cursor_args
                .iter()
                .filter(|&&arg| arg == "--add-dir")
                .count(),
            3
        );
    }
}
