//! One advisor question: stream the reply, then check the paths it recommends.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::Stdio;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use super::cli::{command_with_env, find_binary};
use super::invocation::{
    CursorHome, PromptMode, TempPromptFile, claude_invocation, cursor_invocation, feed_stdin,
};
use super::prompt::{
    build_conversation_prompt, build_system_instructions_with_context, sanitize_docker_snapshot,
};
use super::provider::{CLAUDE_EFFORTS, is_model_id};
use super::recommend::{extract_recommendations, resolve_recommendations};
use super::safety::{claude_settings, cursor_config};
use super::stream::{JsonStream, visible_streaming_prefix};
use super::types::{AiQuery, AiQueryEvent};
use crate::{platform, scan};

static AI_GENERATION: AtomicU64 = AtomicU64::new(0);
static RUNNING_CHILD: Mutex<Option<platform::ChildHandle>> = Mutex::new(None);

pub fn stop_ai_query() {
    AI_GENERATION.fetch_add(1, Ordering::AcqRel);
    kill_running_child();
}

fn kill_running_child() {
    if let Ok(mut guard) = RUNNING_CHILD.lock()
        && let Some(handle) = guard.take()
    {
        platform::terminate(&handle);
    }
}

/// Forget `handle` unless a newer query has already registered its own child.
fn clear_running_child(handle: &platform::ChildHandle) {
    if let Ok(mut guard) = RUNNING_CHILD.lock()
        && guard.as_ref() == Some(handle)
    {
        *guard = None;
    }
}

/// Ask the advisor and wait for the whole reply, passing each piece to `on_event` as it streams.
pub fn query_ai(query: &AiQuery, on_event: impl Fn(AiQueryEvent)) -> Result<(), String> {
    let provider = query.provider.as_str();
    let current_path = query
        .current_path
        .as_deref()
        .and_then(|path| platform::normalize_input(path).ok());
    let current_path = current_path.as_deref();
    let model = query.model.as_deref().filter(|m| !m.is_empty());
    if let Some(model) = model
        && !is_model_id(model)
    {
        return Err(format!("Unknown model: {model}"));
    }
    let effort = query.effort.as_deref().filter(|e| !e.is_empty());
    if let Some(effort) = effort
        && !CLAUDE_EFFORTS.contains(&effort)
    {
        return Err(format!("Unknown effort level: {effort}"));
    }

    let generation = AI_GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
    kill_running_child();

    let cancelled = || AI_GENERATION.load(Ordering::Acquire) != generation;

    on_event(AiQueryEvent::Status {
        message: "Gathering scanned storage data…".into(),
    });

    let snapshot = scan::storage_snapshot(current_path);
    if cancelled() {
        return Ok(());
    }

    let dev_snapshot = crate::dev::latest_dev_snapshot();
    let docker_snapshot = crate::dev::latest_docker_snapshot();
    let docker_summary = docker_snapshot
        .as_ref()
        .map(sanitize_docker_snapshot)
        .map(|snapshot| crate::dev::format_docker_prompt_summary(&snapshot));
    let current_explanation = current_path
        .filter(|p| !p.is_empty() && *p != platform::VIRTUAL_ROOT)
        .map(Path::new)
        .filter(|p| p.exists())
        .map(crate::dev::explain_path);
    let system_context = build_system_instructions_with_context(
        &snapshot,
        dev_snapshot.as_ref(),
        docker_summary.as_deref(),
        current_explanation.as_ref(),
    );
    let conversation_prompt = build_conversation_prompt(&query.prompt, &query.history);

    let home_dir = platform::home_dir()
        .map(|home| home.to_string_lossy().into_owned())
        .unwrap_or_else(platform::fallback_home_dir);
    let work_dir = current_path
        .filter(|p| Path::new(p).is_dir())
        .unwrap_or(&home_dir);
    let extra_dirs = temp_read_dirs();

    let settings = claude_settings();
    let mut prompt_files: Option<(TempPromptFile, TempPromptFile)> = None;
    let mut cursor_home: Option<CursorHome> = None;
    let (mut cmd, stdin_text) = match provider {
        "claude" => {
            let binary = find_binary(&["claude"]).ok_or_else(|| {
                "Claude Code CLI (`claude`) was not found. Install Claude Code first.".to_string()
            })?;
            on_event(AiQueryEvent::Status {
                message: "Querying Claude Code…".into(),
            });
            let mut c = command_with_env(&binary);
            c.current_dir(work_dir);
            let mode = if platform::PROMPT_VIA_STDIN {
                let create = |contents: &str| {
                    TempPromptFile::create(contents)
                        .map_err(|err| format!("Failed to write the prompt file: {err}"))
                };
                let (system, settings) =
                    prompt_files.insert((create(&system_context)?, create(&settings)?));
                PromptMode::Stdin {
                    system_file: system.path(),
                    settings_file: settings.path(),
                }
            } else {
                PromptMode::Argv {
                    settings: &settings,
                }
            };
            // Text output arrives only once the whole answer is done, so stream JSON events instead.
            let invocation = claude_invocation(
                mode,
                &system_context,
                &conversation_prompt,
                &home_dir,
                work_dir,
                &extra_dirs,
                model,
                effort,
            );
            c.args(&invocation.args);
            (c, invocation.stdin)
        }
        "cursor" => {
            let binary = find_binary(&["cursor-agent", "agent"]).ok_or_else(|| {
                "Cursor CLI (`cursor-agent`) was not found. Install Cursor CLI first.".to_string()
            })?;
            on_event(AiQueryEvent::Status {
                message: "Querying Cursor Agent…".into(),
            });
            let combined = format!("{system_context}\n\n---\n\n{conversation_prompt}");
            let home = CursorHome::create(&cursor_config(&home_dir))
                .map_err(|err| format!("Failed to prepare Cursor's config: {err}"))?;
            let home = cursor_home.insert(home);
            let workspace = home.workspace();
            let mut c = command_with_env(&binary);
            c.current_dir(&workspace);
            c.env("CURSOR_CONFIG_DIR", home.config_dir());
            c.env("CURSOR_DATA_DIR", home.data_dir());
            let invocation = cursor_invocation(
                platform::PROMPT_VIA_STDIN,
                &combined,
                &workspace,
                &home_dir,
                work_dir,
                &extra_dirs,
                model,
            );
            c.args(&invocation.args);
            (c, invocation.stdin)
        }
        other => return Err(format!("Unsupported AI provider: {other}")),
    };

    cmd.stdin(if stdin_text.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let (mut child, handle) = platform::spawn_tracked(&mut cmd)
        .map_err(|err| format!("Failed to start {provider}: {err}"))?;

    if let Ok(mut guard) = RUNNING_CHILD.lock() {
        *guard = Some(handle.clone());
    }
    // A stop that landed before the id was registered had no child to kill.
    if cancelled() {
        platform::terminate(&handle);
        let _ = child.kill();
    } else if let (Some(text), Some(stdin)) = (stdin_text, child.stdin.take()) {
        feed_stdin(stdin, text);
    }

    let stdout = child.stdout.take().ok_or("Failed to capture stdout")?;
    let stderr = child.stderr.take().ok_or("Failed to capture stderr")?;

    let stderr_thread = std::thread::spawn(move || {
        let mut err_text = String::new();
        let reader = BufReader::new(stderr);
        for line in reader.lines().map_while(Result::ok) {
            if line.starts_with("Tip: You can start the Cursor CLI") {
                continue;
            }
            if !err_text.is_empty() {
                err_text.push('\n');
            }
            err_text.push_str(&line);
        }
        err_text
    });

    let mut stream = JsonStream::new(provider == "cursor");
    let reader = BufReader::new(stdout);
    for line in reader.lines() {
        if cancelled() {
            platform::terminate(&handle);
            let _ = child.kill();
            break;
        }
        let Ok(line) = line else { break };
        if !stream.feed(&line) {
            continue;
        }
        let visible = visible_streaming_prefix(&stream.text);
        on_event(AiQueryEvent::Chunk {
            text: visible.to_string(),
        });
    }

    // Cleared before reaping, so a stop never signals a process id the system has reused.
    clear_running_child(&handle);
    if cancelled() {
        platform::terminate(&handle);
        let _ = child.kill();
    }
    let status = child.wait();
    // Dropping the handle closes the job object before joining stderr, so orphaned grandchildren
    // cannot keep the pipe open and deadlock the join.
    platform::release_child(handle);
    drop(prompt_files);
    drop(cursor_home);
    let status = status.map_err(|err| err.to_string())?;
    let stderr_output = stderr_thread.join().unwrap_or_default();

    if cancelled() {
        return Ok(());
    }

    if stream.is_error || !status.success() {
        let msg = [
            stream.result.as_deref(),
            Some(stderr_output.as_str()),
            Some(&stream.text),
        ]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|text| !text.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            format!(
                "{provider} exited with status {status}. Check that your subscription is signed in."
            )
        });
        return Err(msg);
    }

    // The result holds the final reply alone, without the notes written between tool calls.
    let final_output = match stream.result {
        Some(result) if !result.trim().is_empty() => result,
        _ => stream.text,
    };

    on_event(AiQueryEvent::Status {
        message: "Verifying recommended paths on disk…".into(),
    });

    let (answer, raw_recs) = extract_recommendations(&final_output);
    let recommendations = resolve_recommendations(raw_recs, &cancelled);
    if cancelled() {
        return Ok(());
    }

    on_event(AiQueryEvent::Done {
        answer,
        recommendations,
    });

    Ok(())
}

/// Existing temp directories the advisor may inspect read-only via `--add-dir`.
fn temp_read_dirs() -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    let mut push_existing = |path: &Path| {
        if !path.is_dir() {
            return;
        }
        let s = path.to_string_lossy().into_owned();
        if s.is_empty() {
            return;
        }
        if !dirs
            .iter()
            .any(|seen| platform::paths_equal(Path::new(&s), Path::new(seen)))
        {
            dirs.push(s);
        }
    };

    let temp_dir = std::env::temp_dir();
    if let Ok(canon) = dunce::canonicalize(&temp_dir) {
        push_existing(&canon);
        if !platform::paths_equal(&canon, &temp_dir) {
            push_existing(&temp_dir);
        }
    } else {
        push_existing(&temp_dir);
    }

    // Canonical, so `/tmp` and `/private/tmp` are not both added.
    for dir in platform::claude_temp_dirs(platform::claude_tmpdir_var().as_deref()) {
        push_existing(&dunce::canonicalize(&dir).unwrap_or(dir));
    }

    #[cfg(target_os = "macos")]
    push_existing(Path::new("/private/tmp"));

    dirs
}
