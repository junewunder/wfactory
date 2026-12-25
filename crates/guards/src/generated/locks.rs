use std::path::Path;

const LOCK_FILES: [(&str, &str); 22] = [
    ("Cargo.lock", "cargo update"),
    ("package-lock.json", "npm install"),
    ("npm-shrinkwrap.json", "npm install"),
    ("yarn.lock", "yarn install"),
    ("pnpm-lock.yaml", "pnpm install"),
    ("bun.lock", "bun install"),
    ("bun.lockb", "bun install"),
    ("deno.lock", "deno install"),
    ("poetry.lock", "poetry lock"),
    ("uv.lock", "uv lock"),
    ("pdm.lock", "pdm lock"),
    ("pixi.lock", "pixi lock"),
    ("Pipfile.lock", "pipenv lock"),
    ("Gemfile.lock", "bundle install"),
    ("composer.lock", "composer update"),
    ("go.sum", "go mod tidy"),
    ("mix.lock", "mix deps.get"),
    ("pubspec.lock", "dart pub get"),
    ("Podfile.lock", "pod install"),
    ("Package.resolved", "swift package resolve"),
    ("flake.lock", "nix flake update"),
    (".terraform.lock.hcl", "terraform init"),
];

pub fn command_for(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?;
    LOCK_FILES
        .iter()
        .find(|(lock, _)| name == *lock)
        .map(|(_, command)| *command)
}
