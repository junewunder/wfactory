use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const READ_AND_WRITTEN_AS_THE_UMASK_ALLOWS: u32 = 0o666;

#[derive(Default)]
pub(crate) struct Html(pub(crate) String);

impl Html {
    pub(crate) fn markup(&mut self, markup: &'static str) -> &mut Html {
        self.0.push_str(markup);
        self
    }

    pub(crate) fn text(&mut self, text: &str) -> &mut Html {
        for letter in text.chars() {
            match letter {
                '&' => self.0.push_str("&amp;"),
                '<' => self.0.push_str("&lt;"),
                '>' => self.0.push_str("&gt;"),
                '"' => self.0.push_str("&quot;"),
                '\'' => self.0.push_str("&#39;"),
                letter => self.0.push(letter),
            }
        }
        self
    }

    pub(crate) fn quiet(&mut self, text: &str) -> &mut Html {
        self.markup("<p class=\"quiet\">").text(text).markup("</p>")
    }
}

pub(crate) fn replace_whole(to: &Path, html: &str) -> std::io::Result<PathBuf> {
    let path = std::fs::canonicalize(to).unwrap_or_else(|_| to.to_owned());
    let directory = path
        .parent()
        .filter(|directory| !directory.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let partial = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(
            READ_AND_WRITTEN_AS_THE_UMASK_ALLOWS,
        ))
        .tempfile_in(directory)?;
    if let Ok(before) = std::fs::metadata(&path) {
        partial.as_file().set_permissions(before.permissions())?;
    }
    std::fs::write(partial.path(), html)?;
    partial.persist(&path)?;
    Ok(path)
}
