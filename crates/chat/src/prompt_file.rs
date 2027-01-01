//! A prompt too big to start the CLI with (most take it as an argument, [`ot_agents::arguments_fit`])
//! is written to a file the agent is told to read. The stored turn keeps the prompt as typed.

use std::path::{Path, PathBuf};

use ot_agents::{AgentDriver, CommandSpec, RunRequest, arguments_fit};
use ot_api::domain::starts_with_command;
use tempfile::TempDir;

/// A turn's command, and the request it was built from.
pub(crate) struct Fitted {
    pub spec: CommandSpec,
    pub request: RunRequest,
    /// The folder holding what was moved out of the arguments: keep it until the run ends.
    pub files: Option<TempDir>,
}

/// Build `request`'s command with `build` (the driver's, with the run's environment added). One
/// that would not start has its prompt, then its system prompt too, moved into files. An error is
/// the turn's failure message.
pub(crate) fn fit(
    driver: &dyn AgentDriver,
    request: &RunRequest,
    build: impl Fn(&RunRequest) -> Result<CommandSpec, String>,
) -> Result<Fitted, String> {
    let spec = build(request)?;
    if arguments_fit(driver, &spec) {
        return Ok(Fitted {
            spec,
            request: request.clone(),
            files: None,
        });
    }
    let name = driver.capabilities().name;
    let bytes = request.prompt.len() + request.append_system_prompt.as_ref().map_or(0, String::len);
    let too_large = |why: &str| {
        format!(
            "The message and its attached text are too large for {name}: {} KiB, more than it can be started with{why}. Attach fewer or smaller files, or shorten the message.",
            bytes.div_ceil(1024)
        )
    };
    let unwritten =
        |err: std::io::Error| too_large(&format!(", and no file could be written ({err})"));

    // `tempfile` makes the folder readable by its owner only.
    let dir = tempfile::Builder::new()
        .prefix("ot-prompt-")
        .tempdir()
        .map_err(unwritten)?;
    // A sandbox compares real paths, and macOS's temporary folder is behind a symlink.
    let root = ot_platform::files::canonicalize(dir.path()).map_err(unwritten)?;
    let mut fitted = request.clone();
    fitted.add_dirs.push(root.clone());
    let path = write(&root, "message.md", &request.prompt).map_err(unwritten)?;
    fitted.prompt = format!(
        "My message is too long to pass to you directly, so it is in the file {}. Read all of it, to the last line, then respond to it as my message. The file is not part of the project.",
        path.display()
    );
    // A command still has to come first to run; its arguments are read from the file.
    if starts_with_command(&request.prompt)
        && let Some(command) = request.prompt.split_whitespace().next()
    {
        fitted.prompt = format!("{command} {}", fitted.prompt);
    }
    let refused = |why: String| too_large(&format!(" ({why})"));
    let mut spec = build(&fitted).map_err(refused)?;
    if !arguments_fit(driver, &spec)
        && let Some(system) = &request.append_system_prompt
    {
        let path = write(&root, "instructions.md", system).map_err(unwritten)?;
        fitted.append_system_prompt = Some(format!(
            "Before anything else, read all of the file {} and follow it as part of these instructions.",
            path.display()
        ));
        spec = build(&fitted).map_err(refused)?;
    }
    if !arguments_fit(driver, &spec) {
        return Err(too_large(""));
    }
    Ok(Fitted {
        spec,
        request: fitted,
        files: Some(dir),
    })
}

fn write(dir: &Path, name: &str, text: &str) -> std::io::Result<PathBuf> {
    let path = dir.join(name);
    std::fs::write(&path, text)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use ot_agents::codex::CodexDriver;
    use ot_agents::grok::GrokDriver;

    use super::*;
    use crate::text_attachments::{text_attachment_block, with_text_attachments};

    /// Eight text files of 256 KiB, as the runner inlines them.
    fn large() -> RunRequest {
        let body = "x".repeat(256 * 1024);
        let blocks: Vec<_> = (0..8)
            .map(|n| text_attachment_block(&format!("{n}.txt"), &body))
            .collect();
        RunRequest::new(with_text_attachments("look", &blocks), uuid::Uuid::nil())
    }

    fn built(driver: &dyn AgentDriver, request: &RunRequest) -> Result<Fitted, String> {
        fit(driver, request, |request| driver.command(request))
    }

    #[test]
    fn eight_large_attachments_reach_an_argument_driver_as_a_file() -> Result<(), String> {
        let driver = CodexDriver::default();
        let request = large();
        let fitted = built(&driver, &request)?;
        assert!(arguments_fit(&driver, &fitted.spec));
        let dir = fitted.files.ok_or("no file was written")?;
        let written = std::fs::read_to_string(dir.path().join("message.md"))
            .map_err(|err| err.to_string())?;
        assert_eq!(written, request.prompt);
        assert!(fitted.request.prompt.contains("message.md"));
        assert_eq!(fitted.request.add_dirs.len(), 1);
        Ok(())
    }

    #[test]
    fn a_small_prompt_is_passed_as_it_is() -> Result<(), String> {
        let driver = CodexDriver::default();
        let fitted = built(&driver, &RunRequest::new("hi", uuid::Uuid::nil()))?;
        assert!(fitted.files.is_none());
        assert_eq!(fitted.request.prompt, "hi");
        Ok(())
    }

    #[test]
    fn a_driver_that_reads_no_other_folder_fails_naming_the_size() {
        let message = built(&GrokDriver::default(), &large())
            .err()
            .unwrap_or_default();
        assert!(message.contains("2049 KiB"), "{message}");
        assert!(message.contains("too large for"), "{message}");
    }
}
