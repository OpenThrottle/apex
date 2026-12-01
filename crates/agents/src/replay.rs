//! Reading a recorded session (`fixtures/replays/`): the spec drivers are tested against.

use std::path::Path;

use serde::Deserialize;

#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    #[error("reading {0}: {1}")]
    Io(String, #[source] std::io::Error),
    #[error("line {0}: {1}")]
    Frame(usize, #[source] serde_json::Error),
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Frame {
    Header(Header),
    Outbound {
        channel: String,
        #[serde(default)]
        argv: Vec<String>,
        /// One line written to the CLI's stdin (`channel: "stdin"`), newline stripped.
        #[serde(default)]
        data: String,
    },
    Inbound {
        channel: String,
        data: String,
    },
    Exit {
        code: Option<i32>,
        signal: Option<String>,
    },
}

/// The recording's header.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Header {
    pub backend: String,
    pub cli_version: String,
    /// `null` when the recording used the CLI's default model.
    #[serde(default)]
    pub model: Option<String>,
    pub scenario: String,
}

/// One recorded run.
#[derive(Clone, Debug, Default)]
pub struct Recording {
    pub header: Header,
    pub argv: Vec<String>,
    /// What the host wrote to the CLI's stdin, a line each (the prompt of a prompting turn, then
    /// its permission answers); empty for every other recording.
    pub stdin: Vec<String>,
    /// stdout split into lines.
    pub stdout: Vec<String>,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
}

impl Recording {
    pub fn load(path: &Path) -> Result<Self, ReplayError> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| ReplayError::Io(path.display().to_string(), e))?;
        let mut recording = Self::default();
        for (n, line) in text
            .lines()
            .enumerate()
            .filter(|(_, l)| !l.trim().is_empty())
        {
            match serde_json::from_str::<Frame>(line).map_err(|e| ReplayError::Frame(n + 1, e))? {
                Frame::Header(header) => recording.header = header,
                Frame::Outbound { channel, argv, .. } if channel == "argv" => recording.argv = argv,
                Frame::Outbound { channel, data, .. } if channel == "stdin" => {
                    recording.stdin.push(data);
                }
                Frame::Outbound { .. } => {}
                // The recorder writes one frame per stdout line, newline stripped.
                Frame::Inbound { channel, data } if channel == "stdout" => {
                    recording.stdout.extend(data.lines().map(str::to_owned));
                }
                Frame::Inbound { data, .. } => recording.stderr.push_str(&data),
                Frame::Exit { code, signal } => {
                    recording.exit_code = code;
                    recording.signal = signal;
                }
            }
        }
        Ok(recording)
    }
}
