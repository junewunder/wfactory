use std::cmp::Reverse;

use crate::arguments::Positional;
use crate::{Does, Kind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Meaning {
    Is(Kind),
    Acts(Does),
}

const FORMAT: Meaning = Meaning::Is(Kind::Format);
const LINT: Meaning = Meaning::Is(Kind::Lint);
const TYPES: Meaning = Meaning::Is(Kind::Types);
const TESTS: Meaning = Meaning::Is(Kind::Tests);
const BUILD: Meaning = Meaning::Is(Kind::Build);
const DEPLOYS: Meaning = Meaning::Acts(Does::Deploys);
const PUBLISHES: Meaning = Meaning::Acts(Does::Publishes);
const INSTALLS: Meaning = Meaning::Acts(Does::Installs);
const SERVES: Meaning = Meaning::Acts(Does::StartsAServer);

const TOOLS: &[(Meaning, &[&str])] = &[
    (
        FORMAT,
        &[
            "prettier",
            "oxfmt",
            "dprint",
            "biome format",
            "deno fmt",
            "cargo fmt",
            "rustfmt",
            "taplo",
            "ruff format",
            "black",
            "isort",
            "yapf",
            "gofmt",
            "go fmt",
            "gofumpt",
            "goimports",
            "clang-format",
            "shfmt",
            "terraform fmt",
            "just --fmt",
        ],
    ),
    (
        LINT,
        &[
            "eslint",
            "oxlint",
            "biome",
            "biome check",
            "biome lint",
            "biome ci",
            "deno lint",
            "next lint",
            "ng lint",
            "stylelint",
            "markdownlint",
            "markdownlint-cli2",
            "commitlint",
            "knip",
            "publint",
            "cspell",
            "cargo clippy",
            "cargo deny",
            "cargo audit",
            "cargo machete",
            "ruff",
            "ruff check",
            "flake8",
            "pylint",
            "bandit",
            "codespell",
            "go vet",
            "golangci-lint",
            "staticcheck",
            "clang-tidy",
            "shellcheck",
            "hadolint",
            "yamllint",
            "actionlint",
            "typos",
            "pre-commit run",
            "rubocop",
            "goreleaser check",
        ],
    ),
    (
        TYPES,
        &[
            "tsc",
            "vue-tsc",
            "svelte-check",
            "astro check",
            "nuxt typecheck",
            "deno check",
            "cargo check",
            "mypy",
            "pyright",
            "basedpyright",
            "ty check",
            "pyrefly check",
            "pyre check",
        ],
    ),
    (
        TESTS,
        &[
            "jest",
            "vitest",
            "mocha",
            "ava",
            "tap",
            "cypress run",
            "playwright test",
            "node --test",
            "bun test",
            "deno test",
            "ng test",
            "react-scripts test",
            "cargo test",
            "cargo nextest",
            "cargo miri",
            "pytest",
            "unittest",
            "tox",
            "nox",
            "manage test",
            "setup test",
            "go test",
            "gotestsum",
            "ctest",
            "bats",
            "rspec",
            "mvn test",
            "gradle test",
            "gradlew test",
            "dotnet test",
        ],
    ),
    (
        BUILD,
        &[
            "webpack",
            "webpack build",
            "rollup",
            "esbuild",
            "tsup",
            "tsdown",
            "unbuild",
            "swc",
            "parcel build",
            "vite build",
            "next build",
            "nuxt build",
            "astro build",
            "ng build",
            "react-scripts build",
            "storybook build",
            "bun build",
            "setup build",
            "setup sdist",
            "setup bdist_wheel",
            "cargo build",
            "go build",
            "docker build",
            "docker buildx",
            "docker compose build",
            "cmake --build",
            "ninja",
            "mvn package",
            "gradle build",
            "gradlew build",
            "dotnet build",
            "vercel build",
            "netlify build",
            "goreleaser build",
            "nuxt generate",
        ],
    ),
    (
        DEPLOYS,
        &[
            "vercel",
            "netlify deploy",
            "wrangler deploy",
            "wrangler publish",
            "wrangler pages deploy",
            "wrangler pages publish",
            "firebase deploy",
            "flyctl deploy",
            "fly deploy",
            "railway up",
            "serverless deploy",
            "sls deploy",
            "sam deploy",
            "cdk deploy",
            "sst deploy",
            "pulumi up",
            "terraform apply",
            "terraform destroy",
            "tofu apply",
            "kubectl apply",
            "kubectl create",
            "kubectl delete",
            "kubectl rollout",
            "kubectl set",
            "helm install",
            "helm upgrade",
            "ansible-playbook",
            "gcloud app deploy",
            "gcloud run deploy",
            "gcloud functions deploy",
            "gsutil cp",
            "gsutil rsync",
            "aws s3 cp",
            "aws s3 sync",
            "aws s3 mv",
            "aws cloudformation deploy",
            "aws lambda update-function-code",
            "gh-pages",
            "mkdocs gh-deploy",
            "cap",
            "rsync",
            "scp",
            "sftp",
            "ssh",
            "docker stack deploy",
        ],
    ),
    (
        PUBLISHES,
        &[
            "git push",
            "cargo publish",
            "cargo release",
            "twine upload",
            "setup upload",
            "uv publish",
            "poetry publish",
            "pdm publish",
            "flit publish",
            "hatch publish",
            "docker push",
            "docker build --push",
            "docker buildx build --push",
            "docker compose push",
            "podman push",
            "gh release create",
            "gh release upload",
            "gh release edit",
            "changeset publish",
            "lerna publish",
            "nx release",
            "semantic-release",
            "release-it",
            "np",
            "goreleaser",
            "gem push",
            "vsce publish",
            "ovsx publish",
            "mvn deploy",
        ],
    ),
    (
        INSTALLS,
        &[
            "install",
            "husky",
            "husky install",
            "playwright install",
            "cypress install",
            "cargo install",
            "cargo binstall",
            "rustup",
            "pip install",
            "pip3 install",
            "uv sync",
            "uv add",
            "uv pip",
            "uv tool install",
            "poetry install",
            "pdm install",
            "pdm sync",
            "pipenv install",
            "conda install",
            "pre-commit install",
            "go install",
            "go get",
            "go mod download",
            "bundle install",
            "gem install",
            "composer install",
            "apt install",
            "apt-get install",
            "brew install",
            "brew bundle",
            "apk add",
            "dnf install",
            "lerna bootstrap",
            "corepack",
        ],
    ),
    (
        SERVES,
        &[
            "vite",
            "vite dev",
            "vite serve",
            "vite preview",
            "next",
            "next dev",
            "next start",
            "nuxt",
            "nuxt dev",
            "nuxt preview",
            "astro dev",
            "astro preview",
            "ng serve",
            "parcel",
            "webpack serve",
            "webpack-dev-server",
            "storybook dev",
            "start-storybook",
            "wrangler dev",
            "wrangler pages dev",
            "vercel dev",
            "netlify dev",
            "firebase serve",
            "firebase emulators:start",
            "react-scripts start",
            "http-server",
            "live-server",
            "serve",
            "nodemon",
            "start-server-and-test",
            "http.server",
            "manage runserver",
            "flask run",
            "uvicorn",
            "gunicorn",
            "hypercorn",
            "fastapi",
            "rails server",
            "rails s",
            "puma",
            "docker compose up",
            "docker compose start",
            "docker-compose up",
            "air",
            "mkdocs serve",
        ],
    ),
];

const HARMLESS: &[&str] = &[
    "echo", "printf", "mkdir", "rm", "rimraf", "true", "false", "exit", "set", "test", "[", "[[",
    "which", "type", "hash", "export", "sleep", "wait", "fi", "done",
];

const TESTS_OF_THE_SHELL: &[&str] = &["test", "[", "[["];

const ONLY_SET_UP: &[&str] = &[
    "cp", "mv", "ln", "tar", "zip", "unzip", "cat", "chmod", "touch", "ls", "cd", "pwd", "date",
    "uname", "id", "head", "tail", "tee", "trap", "read", "local", "shift", "for", "case", "esac",
    "function", "{", "}", "return", "unset", "pushd", "popd", ":",
];

const TAKE_FILE_NAMES: &[&str] = &[
    "cp", "mv", "ln", "tar", "zip", "unzip", "cat", "sed", "awk", "grep", "rg", "find", "chmod",
    "touch", "ls", "diff", "for", "jq",
];

#[cfg(test)]
pub fn of(kind: Kind) -> impl Iterator<Item = &'static str> {
    TOOLS
        .iter()
        .filter(move |(meaning, _)| *meaning == Meaning::Is(kind))
        .flat_map(|(_, tools)| tools.iter().copied())
}

const RUN_WHAT_A_REPOSITORY_HOLDS: &[&str] = &[
    "npm", "pnpm", "yarn", "npx", "bunx", "make", "gmake", "turbo", "nx", "lerna", "sh", "bash",
    "zsh", "python", "python3", "tsx", "ts-node", "ruby", "perl", "php", "uvx", "pipx", "hatch",
];

pub fn is_one(program: &str) -> bool {
    RUN_WHAT_A_REPOSITORY_HOLDS.contains(&program)
        || TOOLS
            .iter()
            .flat_map(|(_, tools)| *tools)
            .any(|tool| tool.split(' ').next() == Some(program))
}

pub fn is_harmless(program: &str) -> bool {
    HARMLESS.contains(&program)
}

pub fn is_a_test(program: &str) -> bool {
    TESTS_OF_THE_SHELL.contains(&program)
}

pub fn only_sets_up(program: &str) -> bool {
    is_harmless(program) || ONLY_SET_UP.contains(&program)
}

pub fn takes_file_names(program: &str) -> bool {
    TAKE_FILE_NAMES.contains(&program)
}

pub fn meaning(
    program: &str,
    arguments: &[Positional<'_>],
    flags: &[&str],
) -> Option<(Meaning, String)> {
    let words_passed_over = |tool: &str| {
        let words = tool.strip_prefix(program)?;
        if !words.is_empty() && !words.starts_with(' ') {
            return None;
        }
        let mut arguments = arguments.iter();
        let mut passed_over = 0usize;
        for word in words.split_whitespace() {
            if word.starts_with('-') {
                if !flags.contains(&word) {
                    return None;
                }
                continue;
            }
            loop {
                let given = arguments.next()?;
                if given.word == word {
                    break;
                }
                if !given.may_be_a_value() {
                    return None;
                }
                passed_over += 1;
            }
        }
        Some(passed_over)
    };
    TOOLS
        .iter()
        .flat_map(|(meaning, tools)| tools.iter().map(|tool| (*meaning, *tool)))
        .filter_map(|(meaning, tool)| Some((meaning, tool, words_passed_over(tool)?)))
        .max_by_key(|(_, tool, passed_over)| (tool.split(' ').count(), Reverse(*passed_over)))
        .map(|(meaning, tool, _)| (meaning, tool.to_owned()))
}
