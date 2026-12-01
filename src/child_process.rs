//! Command constructors shared by all subprocess launch paths.

use std::ffi::OsStr;

pub(crate) fn command(program: impl AsRef<OsStr>) -> std::process::Command {
    let command = std::process::Command::new(program);
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let mut command = command;
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        use std::os::unix::process::CommandExt;

        // SAFETY: the hook uses only async-signal-safe operations.
        unsafe { command.pre_exec(close_on_exec_hook()) };
    }
    command
}

#[cfg(feature = "async")]
pub(crate) fn async_command(program: impl AsRef<OsStr>) -> tokio::process::Command {
    let command = tokio::process::Command::new(program);
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let mut command = command;
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    // SAFETY: the hook uses only async-signal-safe operations.
    unsafe {
        command.pre_exec(close_on_exec_hook());
    }
    command
}

/// Apple targets create pipes before setting CLOEXEC. A concurrent fork can
/// inherit the pipes in that window and keep a sibling from seeing EOF.
#[cfg(any(target_os = "macos", target_os = "ios"))]
fn close_on_exec_hook() -> impl FnMut() -> std::io::Result<()> + Send + Sync + 'static {
    const FD_SCAN_LIMIT: libc::c_int = 65_536;
    let mut limit = std::mem::MaybeUninit::<libc::rlimit>::uninit();
    // SAFETY: getrlimit initializes limit on success. Query it in the parent.
    let end = unsafe {
        if libc::getrlimit(libc::RLIMIT_NOFILE, limit.as_mut_ptr()) == 0 {
            limit
                .assume_init()
                .rlim_cur
                .min(FD_SCAN_LIMIT as libc::rlim_t) as libc::c_int
        } else {
            FD_SCAN_LIMIT
        }
    };

    move || {
        for fd in 3..end {
            // SAFETY: fcntl is async-signal-safe. CLOEXEC keeps Rust's
            // exec-status descriptor open for reporting an exec failure.
            // Empty slots (EBADF) and other errors are ignored.
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
        }
        Ok(())
    }
}

#[cfg(test)]
mod source_tests {
    use std::path::Path;

    /// Every path that launches the Claude CLI must honour
    /// `ClaudeBuilder::die_with_parent`, or the option is silently ignored on
    /// that path. `git` (worktrees) is not the CLI and is exempt.
    #[test]
    fn claude_spawns_apply_die_with_parent() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut sites = 0;
        for entry in std::fs::read_dir(&src).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            if !name.ends_with(".rs") || name == "child_process.rs" || name == "worktrees.rs" {
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap();
            // Unit-test modules sit at the end of each file.
            let production = source.split("\n#[cfg(test)]").next().unwrap();
            let lines: Vec<&str> = production.lines().collect();
            for (index, line) in lines.iter().enumerate() {
                if !line.contains("child_process::async_command(")
                    && !line.contains("child_process::command(")
                {
                    continue;
                }
                sites += 1;
                let applied = lines[index..]
                    .iter()
                    .take_while(|line| {
                        !line.contains(".spawn(") && !line.contains("spawn_retrying")
                    })
                    .any(|line| line.contains("apply_die_with_parent"));
                assert!(
                    applied,
                    "{name}:{}: apply die_with_parent before spawning the CLI",
                    index + 1
                );
            }
        }
        assert!(
            sites >= 4,
            "expected the exec, streaming and duplex spawn sites, found {sites}"
        );
    }

    #[test]
    fn production_commands_use_shared_constructors() {
        fn check_directory(dir: &Path, helper: &Path) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if entry.file_type().unwrap().is_dir() {
                    check_directory(&path, helper);
                    continue;
                }
                if path == helper || path.extension().is_none_or(|ext| ext != "rs") {
                    continue;
                }
                let source = std::fs::read_to_string(&path).unwrap();
                let mut test_item = false;
                let mut skip_body = false;
                for (index, line) in source.lines().enumerate() {
                    if skip_body {
                        // Rustfmt puts a top-level item's closing brace at column zero.
                        skip_body = line != "}";
                        continue;
                    }
                    test_item |= line == "#[cfg(test)]" || line.starts_with("#[cfg(all(test,");
                    if line.is_empty()
                        || line.starts_with("#[")
                        || line.trim_start().starts_with("//")
                    {
                        continue;
                    }
                    skip_body = std::mem::take(&mut test_item) && line.ends_with('{');
                    if skip_body {
                        continue;
                    }
                    // If this fails, use the shared constructor for the new process
                    // so it gets the same descriptor handling as the existing paths.
                    for constructor in ["Command::new(", "StdCommand::new("] {
                        assert!(
                            line.match_indices(constructor).all(|(offset, _)| {
                                line[..offset]
                                    .ends_with(|ch: char| ch.is_alphanumeric() || ch == '_')
                            }),
                            "{}:{}: use crate::child_process to construct child commands",
                            path.display(),
                            index + 1
                        );
                    }
                }
            }
        }

        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        check_directory(&src, &src.join("child_process.rs"));
    }
}

#[cfg(all(test, unix, any(feature = "async", feature = "sync")))]
mod spawn_tests {
    use std::path::Path;

    #[cfg(feature = "async")]
    use crate::ClaudeCommand;
    use crate::{Claude, Error};

    #[cfg(any(
        all(feature = "async", not(target_os = "fuchsia")),
        target_os = "macos",
        target_os = "ios"
    ))]
    fn descriptor_probe() -> (std::os::fd::OwnedFd, Claude) {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

        let (_, writer) = std::io::pipe().unwrap();
        // Use a higher descriptor so the shell cannot reuse it for ordinary I/O.
        // SAFETY: writer is live and fcntl allocates a new descriptor on success.
        let fd = unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_DUPFD, 64) };
        assert!(fd >= 64, "fcntl: {}", std::io::Error::last_os_error());
        // SAFETY: F_DUPFD returned a new descriptor with CLOEXEC clear.
        let writer = unsafe { OwnedFd::from_raw_fd(fd) };
        let claude = Claude::builder()
            .binary(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-claude.sh"))
            .env("FAKE_CLAUDE_PROBE_FD", fd.to_string())
            .build()
            .unwrap();
        (writer, claude)
    }

    #[cfg(all(feature = "async", any(target_os = "macos", target_os = "ios")))]
    #[tokio::test]
    async fn async_exec_marks_inherited_descriptors_close_on_exec() {
        let (_writer, claude) = descriptor_probe();
        let mut reports = Vec::new();
        for via_stdin in [false, true] {
            let output = crate::QueryCommand::new("probe")
                .prompt_via_stdin(via_stdin)
                .execute(&claude)
                .await
                .unwrap();
            reports.push(output.stdout.trim().to_owned());
        }
        assert_eq!(reports, ["fd-closed", "fd-closed"]);
    }

    // Fuchsia's launcher transfers only the configured stdio.
    #[cfg(all(
        feature = "async",
        not(any(target_os = "macos", target_os = "ios", target_os = "fuchsia"))
    ))]
    #[tokio::test]
    async fn async_exec_preserves_inheritable_descriptors() {
        let (_writer, claude) = descriptor_probe();
        let output = crate::VersionCommand::new().execute(&claude).await.unwrap();
        assert_eq!(output.stdout.trim(), "fd-open");
    }

    #[cfg(all(feature = "sync", any(target_os = "macos", target_os = "ios")))]
    #[test]
    fn sync_exec_marks_inherited_descriptors_close_on_exec() {
        let (_writer, claude) = descriptor_probe();
        let mut reports = Vec::new();
        for via_stdin in [false, true] {
            let output = crate::QueryCommand::new("probe")
                .prompt_via_stdin(via_stdin)
                .execute_sync(&claude)
                .unwrap();
            reports.push(output.stdout.trim().to_owned());
        }
        assert_eq!(reports, ["fd-closed", "fd-closed"]);
    }

    #[cfg(all(
        feature = "async",
        feature = "json",
        any(target_os = "macos", target_os = "ios")
    ))]
    #[tokio::test]
    async fn async_streaming_marks_inherited_descriptors_close_on_exec() {
        let (_writer, claude) = descriptor_probe();
        let command =
            crate::QueryCommand::new("probe").output_format(crate::OutputFormat::StreamJson);
        let mut report = None;
        crate::streaming::stream_query(&claude, &command, |event| {
            if let Some(text) = event.result_text() {
                report = Some(text.to_owned());
            }
        })
        .await
        .unwrap();
        assert_eq!(report.as_deref(), Some("fd-closed"));
    }

    #[cfg(all(
        feature = "sync",
        feature = "json",
        any(target_os = "macos", target_os = "ios")
    ))]
    #[test]
    fn sync_streaming_marks_inherited_descriptors_close_on_exec() {
        let (_writer, claude) = descriptor_probe();
        let command =
            crate::QueryCommand::new("probe").output_format(crate::OutputFormat::StreamJson);
        let mut report = None;
        crate::streaming::stream_query_sync(&claude, &command, |event| {
            if let Some(text) = event.result_text() {
                report = Some(text.to_owned());
            }
        })
        .unwrap();
        assert_eq!(report.as_deref(), Some("fd-closed"));
    }

    #[cfg(all(
        feature = "async",
        feature = "json",
        any(target_os = "macos", target_os = "ios")
    ))]
    #[tokio::test]
    async fn duplex_marks_inherited_descriptors_close_on_exec() {
        let (_writer, claude) = descriptor_probe();
        let session = crate::DuplexSession::spawn(&claude, crate::DuplexOptions::default())
            .await
            .unwrap();
        let turn = session.send("probe").await.unwrap();
        session.close().await.unwrap();
        assert_eq!(turn.result_text(), Some("fd-closed"));
    }

    fn unlaunchable_clients(dir: &Path) -> [(Claude, libc::c_int); 2] {
        use std::os::unix::fs::OpenOptionsExt;

        let missing = dir.join("missing");
        let non_executable = dir.join("non-executable");
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&non_executable)
            .unwrap();
        [(missing, libc::ENOENT), (non_executable, libc::EACCES)]
            .map(|(path, errno)| (Claude::builder().binary(path).build().unwrap(), errno))
    }

    fn assert_spawn_error(error: Error, errno: libc::c_int) {
        assert!(
            matches!(&error, Error::Io { message, source, working_dir: None }
                if message == &format!("failed to spawn claude: {source}")
                && source.raw_os_error() == Some(errno)),
            "expected spawn errno {errno}, got {error:?}"
        );
    }

    #[cfg(feature = "async")]
    #[tokio::test]
    async fn async_exec_reports_spawn_errors() {
        let dir = tempfile::tempdir().unwrap();
        for (claude, errno) in unlaunchable_clients(dir.path()) {
            let error = crate::VersionCommand::new()
                .execute(&claude)
                .await
                .unwrap_err();
            assert_spawn_error(error, errno);
        }
    }

    #[cfg(feature = "sync")]
    #[test]
    fn sync_exec_reports_spawn_errors() {
        use crate::ClaudeCommandSyncExt;

        let dir = tempfile::tempdir().unwrap();
        for (claude, errno) in unlaunchable_clients(dir.path()) {
            let error = crate::VersionCommand::new()
                .execute_sync(&claude)
                .unwrap_err();
            assert_spawn_error(error, errno);
        }
    }
}
