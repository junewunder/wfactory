use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, bail};

const READS_NO_CURLRC_AND_ITS_OPTIONS_FROM_STDIN: [&str; 3] = ["--disable", "--config", "-"];
const GIVES_UP_AFTER_SECONDS: &str = "20";
const LONGEST_ANSWER_BYTES: &str = "1048576";

pub struct Answered {
    pub status: String,
    pub body: String,
}

impl Answered {
    pub fn is_success(&self) -> bool {
        self.status.starts_with('2')
    }
}

pub fn request(
    curl: &Path,
    url: &str,
    authorization: Option<&str>,
    json_to_post: Option<&str>,
) -> anyhow::Result<Answered> {
    let mut options = vec![
        option("url", url),
        option("max-time", GIVES_UP_AFTER_SECONDS),
        option("max-filesize", LONGEST_ANSWER_BYTES),
        option("write-out", "\n%{http_code}"),
        String::from("globoff\nsilent\nshow-error\n"),
    ];
    if let Some(body) = json_to_post {
        options.push(option("header", "Content-Type: application/json"));
        options.push(option("data-raw", body));
    }
    options.extend(authorization.map(|header| option("header", header)));
    let mut child = Command::new(curl)
        .args(READS_NO_CURLRC_AND_ITS_OPTIONS_FROM_STDIN)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("cannot run {}, which speaks to the server", curl.display()))?;
    let written = child.stdin.take().map_or(Ok(()), |mut stdin| {
        stdin.write_all(options.concat().as_bytes())
    });
    let output = child.wait_with_output().context("cannot wait for curl")?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        bail!("{} ({})", said.trim(), output.status);
    }
    written.context("curl did not read what to ask")?;
    let printed = String::from_utf8_lossy(&output.stdout);
    let (body, status) = printed
        .rsplit_once('\n')
        .context("curl did not say how the server answered")?;
    Ok(Answered {
        status: status.to_owned(),
        body: body.trim().to_owned(),
    })
}

fn option(name: &str, value: &str) -> String {
    let mut quoted = String::with_capacity(value.len());
    for letter in value.chars() {
        match letter {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            other => quoted.push(other),
        }
    }
    format!("{name} = \"{quoted}\"\n")
}
