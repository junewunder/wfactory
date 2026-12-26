#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Command;

use repo_checks::{
    Job, Listing, NotFollowedBecause, Reason, RunsHere, Step, System, What, list_as_on,
};
use serde_json::json;

fn listed(files: &[(&str, &str)]) -> Listing {
    let repo = tempfile::tempdir().unwrap();
    let made = Command::new("git")
        .args(["init", "-q"])
        .current_dir(repo.path())
        .status()
        .unwrap();
    assert!(made.success());
    for (name, text) in files {
        let path = repo.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap_or(Path::new("/"))).unwrap();
        std::fs::write(path, text).unwrap();
    }
    list_as_on(repo.path(), System::Linux).unwrap()
}

fn with_jobs(jobs: &str) -> Listing {
    let listing = listed(&[(
        ".github/workflows/ci.yml",
        &format!("on: pull_request\njobs:\n{jobs}"),
    )]);
    assert_eq!(listing.not_read, []);
    listing
}

fn job<'a>(listing: &'a Listing, name: &str) -> &'a Job {
    listing
        .ci
        .iter()
        .find(|job| job.name == name)
        .unwrap_or_else(|| panic!("no job {name}: {listing:#?}"))
}

fn names(listing: &Listing) -> Vec<&str> {
    listing.ci.iter().map(|job| job.name.as_str()).collect()
}

fn command(step: &Step) -> (&str, &str, Vec<(&str, &str)>) {
    let What::Command {
        command,
        directory,
        calls,
        ..
    } = &step.what
    else {
        panic!("not a command: {step:?}");
    };
    let calls = calls
        .iter()
        .map(|called| (called.command.as_str(), called.directory.as_str()))
        .collect();
    (command, directory, calls)
}

fn reads_a_secret(name: &str) -> Reason {
    Reason::ReadsASecret {
        names: vec![name.to_owned()],
    }
}

fn needs_an_output(name: &str) -> Reason {
    Reason::NeedsAnEarlierOutput {
        names: vec![name.to_owned()],
    }
}

fn needs_a_value(name: &str) -> Reason {
    Reason::NeedsAValueFromGithub {
        names: vec![name.to_owned()],
    }
}

const CI: &str = r"
name: CI
on:
  push:
    branches: [main]
  pull_request:
    paths: ['web/**', '!web/docs/**']
    branches: [main]
defaults:
  run:
    working-directory: ./web/
jobs:
  test:
    runs-on: ${{ matrix.os }}
    strategy:
      matrix:
        os: [ubuntu-latest, windows-latest]
        node: [18, 20]
    steps:
      - uses: actions/checkout@v4
      - name: Lint
        run: npm run lint
      - run: |
          npm ci
          npm run lint && npm test
      - id: version
        run: ./version.sh
        working-directory: tools
      - run: echo ${{ steps.version.outputs.it }}
      - run: npm run publish-preview
        env:
          TOKEN: ${{ secrets.NPM_TOKEN }}
      - run: npm run lint -- --node ${{ matrix.node }}
      - run: npm test
        if: runner.os == 'Windows'
  mac:
    runs-on: macos-14
    steps:
      - run: npm run lint
";

#[test]
fn each_step_is_listed_with_its_reason_and_joined_with_the_script_it_calls() {
    let listing = listed(&[
        (
            "web/package.json",
            r#"{"scripts": {"lint": "eslint .", "test": "vitest run"}}"#,
        ),
        (".github/workflows/ci.yml", CI),
    ]);
    assert_eq!(listing.not_read, []);
    assert_eq!(
        names(&listing),
        ["test (${{ matrix.os }}, ${{ matrix.node }})", "mac"]
    );
    let test = &listing.ci[0];
    assert_eq!(test.workflow, "CI");
    assert_eq!(
        serde_json::to_value(&test.on).unwrap(),
        json!([{"event": "pull_request", "paths": ["web/**", "!web/docs/**"], "branches": ["main"]}])
    );
    assert_eq!(
        test.matrices,
        [json!({"os": ["ubuntu-latest", "windows-latest"], "node": [18, 20]})]
    );
    let systems: Vec<Option<System>> = test.runs_on.iter().map(|on| on.system).collect();
    assert_eq!(systems, [Some(System::Linux), Some(System::Windows)]);

    let lint = ("npm run lint", "web");
    let tests = ("npm run test", "web");
    let steps = &test.steps;
    assert_eq!(
        steps[0].because,
        [Reason::UsesAnAction {
            action: String::from("actions/checkout@v4")
        }]
    );
    assert_eq!(steps[1].name.as_deref(), Some("Lint"));
    assert_eq!(command(&steps[1]), ("npm run lint", "web", vec![lint]));
    assert_eq!(steps[1].runs_here, RunsHere::Yes);
    assert_eq!(
        command(&steps[2]),
        ("npm ci\nnpm run lint && npm test", "web", vec![lint, tests])
    );
    assert_eq!(steps[2].runs_here, RunsHere::Yes);
    assert_eq!(command(&steps[3]), ("./version.sh", "tools", vec![]));
    assert_eq!(
        steps[4].because,
        [needs_an_output("steps.version.outputs.it")]
    );
    assert_eq!(steps[5].because, [reads_a_secret("NPM_TOKEN")]);
    assert_eq!(steps[5].runs_here, RunsHere::No);
    assert_eq!(command(&steps[6]).2, [lint]);
    assert_eq!(steps[6].runs_here, RunsHere::Yes);
    let on_windows = [Reason::NeedsAnotherSystem {
        systems: vec![System::Windows],
    }];
    assert_eq!(steps[7].because, on_windows);
    assert_eq!(
        steps[7].condition.as_deref(),
        Some("runner.os == 'Windows'")
    );
    assert_eq!(
        listing.ci[1].steps[0].because,
        [Reason::NeedsAnotherSystem {
            systems: vec![System::Mac]
        }]
    );
}

#[test]
fn only_what_runs_on_a_pull_request_is_listed() {
    let table = [
        ("{schedule: [{cron: '0 0 * * *'}]}", false),
        ("release", false),
        ("[workflow_dispatch, workflow_call]", false),
        ("{push: {branches: [main]}}", false),
        ("{push: {tags: ['v*']}}", false),
        ("push", true),
        ("{push: {branches: ['**']}}", true),
        ("[pull_request, release]", true),
        ("{pull_request_target: {types: [opened]}}", true),
        ("{pull_request: }", true),
    ];
    for (on, is_listed) in table {
        let text =
            format!("on: {on}\njobs: {{a: {{runs-on: ubuntu-latest, steps: [{{run: make}}]}}}}\n");
        let listing = listed(&[(".github/workflows/a.yaml", &text)]);
        assert_eq!(listing.not_read, [], "{on}");
        assert_eq!(!listing.ci.is_empty(), is_listed, "{on}");
    }
    let elsewhere = listed(&[(
        "web/.github/workflows/ci.yml",
        "on: push\njobs: {a: {runs-on: x, steps: [{run: make}]}}\n",
    )]);
    assert_eq!(elsewhere.ci, []);
}

#[test]
fn a_condition_is_applied_when_the_file_settles_it_and_else_shown_in_its_own_words() {
    let listing = with_jobs(
        "
  settled: {runs-on: ubuntu-latest, if: github.event_name == 'pull_request', steps: [{run: a}]}
  never: {runs-on: ubuntu-latest, if: github.event_name == 'push', steps: [{run: a}]}
  after-never: {runs-on: ubuntu-latest, needs: never, steps: [{run: a}]}
  in-any-case: {runs-on: ubuntu-latest, needs: [never], if: always(), steps: [{run: a}]}
  after-a-failure: {runs-on: ubuntu-latest, needs: never, if: '${{ !success() }}', steps: [{run: a}]}
  after-that: {runs-on: ubuntu-latest, needs: after-a-failure, steps: [{run: a}]}
  not-after-never: {runs-on: ubuntu-latest, needs: never, if: success(), steps: [{run: a}]}
  unread:
    runs-on: ubuntu-latest
    if: ${{ contains(github.event.pull_request.labels.*.name, 'slow') }}
    steps:
      - {run: a, if: steps.x.outputs.changed == 'true'}
      - {run: b, if: false}
      - {run: c, if: failure()}
      - {run: d, if: always()}
      - {run: e, if: '${{ !success() }}'}
      - {run: f, if: }
      - {run: g, if: ''}
",
    );
    assert_eq!(
        names(&listing),
        [
            "settled",
            "in-any-case",
            "after-a-failure",
            "after-that",
            "unread"
        ]
    );
    assert_eq!(
        job(&listing, "after-a-failure").conditions,
        ["${{ !success() }}"]
    );
    assert_eq!(job(&listing, "settled").conditions, Vec::<String>::new());
    let unread = job(&listing, "unread");
    assert_eq!(
        unread.conditions,
        ["${{ contains(github.event.pull_request.labels.*.name, 'slow') }}"]
    );
    let steps: Vec<(&str, Option<&str>)> = unread
        .steps
        .iter()
        .map(|step| (command(step).0, step.condition.as_deref()))
        .collect();
    assert_eq!(
        steps,
        [
            ("a", Some("steps.x.outputs.changed == 'true'")),
            ("c", Some("failure()")),
            ("d", None),
            ("e", Some("${{ !success() }}")),
            ("f", None),
            ("g", None),
        ]
    );
}

#[test]
fn a_condition_that_is_not_text_is_named_and_never_taken_for_no_condition() {
    let listing = listed(&[(
        ".github/workflows/ci.yml",
        "
on: pull_request
jobs:
  tagged: {runs-on: ubuntu-latest, steps: [{run: a}]}
  whole:
    runs-on: ubuntu-latest
    if: !cancelled()
    steps: [{run: a}]
  one-step:
    runs-on: ubuntu-latest
    steps:
      - run: a
      - run: b
        if: !cancelled()
      - {run: c, if: [x]}
",
    )]);
    assert_eq!(names(&listing), ["tagged", "one-step"]);
    let steps = &job(&listing, "one-step").steps;
    assert_eq!(steps.len(), 1);
    assert_eq!(command(&steps[0]).0, "a");
    let errors: Vec<&str> = listing
        .not_read
        .iter()
        .map(|not| not.error.as_str())
        .collect();
    let what = "its if is not text, so put it in quotes or between ${{ and }}";
    assert_eq!(
        errors,
        [
            format!("its job whole: {what}"),
            format!("step 2 of its job one-step: {what}"),
            format!("step 3 of its job one-step: {what}"),
        ]
    );
}

#[test]
fn a_step_is_joined_with_the_scripts_its_matrix_names() {
    let scripts = r#"{"scripts": {"lint": "eslint .", "test": "vitest run"}}"#;
    let listing = listed(&[
        ("package.json", scripts),
        ("web/package.json", scripts),
        ("api/package.json", scripts),
        (
            ".github/workflows/ci.yml",
            "
on: pull_request
jobs:
  tasks:
    runs-on: ubuntu-latest
    strategy: {matrix: {task: [lint, test]}}
    steps: [{run: 'npm run ${{ matrix.task }}'}]
  packages:
    runs-on: ubuntu-latest
    strategy: {matrix: {package: [web, api]}}
    steps:
      - run: npm run lint
        working-directory: ${{ matrix.package }}
  pairs:
    runs-on: ubuntu-latest
    strategy: {matrix: {include: [{package: web, task: lint}, {package: api, task: test}]}}
    defaults: {run: {working-directory: './${{ matrix.package }}'}}
    steps: [{run: 'npm run ${{ matrix.task }}'}]
",
        ),
    ]);
    assert_eq!(listing.not_read, []);
    let steps: Vec<_> = listing
        .ci
        .iter()
        .map(|job| {
            assert_eq!(job.steps.len(), 1);
            assert_eq!(job.steps[0].runs_here, RunsHere::Yes);
            command(&job.steps[0])
        })
        .collect();
    let (lint, test) = ("npm run lint", "npm run test");
    let by_task = "npm run ${{ matrix.task }}";
    assert_eq!(
        steps,
        [
            (by_task, ".", vec![(lint, "."), (test, ".")]),
            (
                lint,
                "${{ matrix.package }}",
                vec![(lint, "api"), (lint, "web")]
            ),
            (
                by_task,
                "./${{ matrix.package }}",
                vec![(lint, "web"), (test, "api")]
            ),
        ]
    );
}

#[test]
fn a_variable_an_earlier_step_wrote_is_an_earlier_output() {
    let listing = with_jobs(
        r#"
  named:
    runs-on: ubuntu-latest
    env: {VERSION: declared}
    steps:
      - run: ./package.sh "$VERSION"
      - run: echo "VERSION=$(./version.sh)" >> "$GITHUB_ENV"
      - run: ./package.sh "$VERSION"
      - run: ./package.sh ${{ env.VERSION }}
      - run: ./package.sh
      - {run: './package.sh "$VERSION"', env: {VERSION: own}}
  windows-shells:
    runs-on: ubuntu-latest
    env: {A: declared, B: declared}
    steps:
      - {run: 'if ($x) { echo "A=1" >> $env:GITHUB_ENV }', shell: pwsh}
      - {run: 'echo B=2>> %GITHUB_ENV%', shell: cmd}
      - run: ./package.sh ${{ env.A }} ${{ env.B }}
  unread:
    runs-on: ubuntu-latest
    steps:
      - run: ./version.sh >> ${{ github.env }}
      - run: ./package.sh "$VERSION"
      - run: ./package.sh ${{ env.VERSION }}
  partly-read:
    runs-on: ubuntu-latest
    steps:
      - run: '{ echo A=1; ./versions.sh; } >> "$GITHUB_ENV"'
      - run: ./package.sh "$VERSION"
      - {run: './package.sh "$VERSION"', env: {A: own}}
  python:
    runs-on: ubuntu-latest
    steps:
      - {run: 'open(os.environ["GITHUB_ENV"], "a").write(x)', shell: python}
      - run: make
  never-written:
    runs-on: ubuntu-latest
    steps:
      - {run: 'echo A=1 >> $GITHUB_ENV', if: false}
      - run: make "$A"
"#,
    );
    let after_the_write = |name: &str, skipped: usize| -> Vec<(RunsHere, Vec<Reason>)> {
        let steps = &job(&listing, name).steps;
        steps[skipped..]
            .iter()
            .map(|step| (step.runs_here, step.because.clone()))
            .collect()
    };
    let may_read = |names: &[&str]| {
        let names = names.iter().map(|name| String::from(*name)).collect();
        (
            RunsHere::CannotTell,
            vec![Reason::MayReadAnEarlierOutput { names }],
        )
    };
    let yes = (RunsHere::Yes, vec![]);
    assert_eq!(after_the_write("named", 0)[0], yes);
    assert_eq!(
        after_the_write("named", 2),
        [
            (RunsHere::No, vec![needs_an_output("$VERSION")]),
            (RunsHere::No, vec![needs_an_output("env.VERSION")]),
            may_read(&["$VERSION"]),
            yes.clone(),
        ]
    );
    assert_eq!(
        after_the_write("unread", 1),
        [
            may_read(&["$GITHUB_ENV"]),
            may_read(&["$GITHUB_ENV", "env.VERSION"])
        ]
    );
    assert_eq!(
        after_the_write("partly-read", 1),
        [may_read(&["$A", "$GITHUB_ENV"]), may_read(&["$GITHUB_ENV"])]
    );
    assert_eq!(
        after_the_write("windows-shells", 2),
        [(
            RunsHere::No,
            vec![Reason::NeedsAnEarlierOutput {
                names: vec!["env.A".to_owned(), "env.B".to_owned()],
            }],
        )]
    );
    assert_eq!(after_the_write("python", 1), [may_read(&["$GITHUB_ENV"])]);
    assert_eq!(after_the_write("never-written", 0), [yes]);
}

#[test]
fn a_reusable_workflow_is_followed_only_in_the_same_repository() {
    let listing = listed(&[
        (
            ".github/workflows/ci.yml",
            "
on: pull_request
jobs:
  web:
    name: Web
    if: github.actor != 'bot'
    uses: ./.github/workflows/checks.yml
    with: {folder: web, runner: ubuntu-latest}
  away: {uses: example/shared/.github/workflows/checks.yml@v1}
  gone: {uses: ./.github/workflows/gone.yml}
  broken: {uses: ./.github/workflows/broken.yml}
",
        ),
        (
            ".github/workflows/checks.yml",
            "
on:
  workflow_call:
    inputs:
      folder: {type: string}
      runner: {type: string}
      script: {type: string, default: lint}
jobs:
  lint:
    runs-on: ${{ inputs.runner }}
    steps:
      - run: npm run ${{ inputs.script }}
        working-directory: ${{ inputs.folder }}
  again: {uses: ./.github/workflows/checks.yml}
",
        ),
        (".github/workflows/broken.yml", "on: [push\njobs: {}\n"),
        ("web/package.json", r#"{"scripts": {"lint": "eslint ."}}"#),
    ]);
    assert_eq!(
        names(&listing),
        ["Web / lint", "Web / again", "away", "gone", "broken"]
    );
    let lint = job(&listing, "Web / lint");
    assert_eq!(lint.file, ".github/workflows/checks.yml");
    assert_eq!(lint.called_from, [".github/workflows/ci.yml"]);
    assert_eq!(lint.conditions, ["github.actor != 'bot'"]);
    assert_eq!(
        command(&lint.steps[0]),
        ("npm run lint", "web", vec![("npm run lint", "web")])
    );
    assert_eq!(lint.steps[0].runs_here, RunsHere::Yes);
    let not_followed = |name: &str| job(&listing, name).not_followed.clone().unwrap();
    let away = not_followed("away");
    assert_eq!(away.uses, "example/shared/.github/workflows/checks.yml@v1");
    assert_eq!(away.because, NotFollowedBecause::Elsewhere);
    assert_eq!(not_followed("gone").because, NotFollowedBecause::Missing);
    assert_eq!(not_followed("broken").because, NotFollowedBecause::NotRead);
    assert_eq!(
        not_followed("Web / again").because,
        NotFollowedBecause::CallsItself
    );
}

#[test]
fn a_workflow_that_cannot_be_read_is_named_and_the_rest_are_listed() {
    let listing = listed(&[
        (".github/workflows/a.yml", "on: push\n\tjobs: x\n"),
        (".github/workflows/b.yml", "on: push\non: pull_request\n"),
        (".github/workflows/c.yml", "- on\n"),
        (".github/workflows/d.yml", "jobs: {}\n"),
        (".github/workflows/e.yml", "on: push\njobs: []\n"),
        (
            ".github/workflows/f.yml",
            "on: push\njobs: {f: {runs-on: linux, steps: [{name: x}, {run: make}]}}\n",
        ),
        (".github/workflows/notes.md", "on: [\n"),
    ]);
    let not_read: Vec<(&str, bool)> = listing
        .not_read
        .iter()
        .map(|not| (not.file.as_str(), not.error.contains("not valid YAML")))
        .collect();
    assert_eq!(
        not_read,
        [
            (".github/workflows/a.yml", true),
            (".github/workflows/b.yml", true),
            (".github/workflows/c.yml", false),
            (".github/workflows/d.yml", false),
            (".github/workflows/e.yml", false),
            (".github/workflows/f.yml", false),
        ]
    );
    assert_eq!(
        listing.not_read[5].error,
        "step 1 of its job f: it has neither a run nor a uses, or both"
    );
    assert_eq!(command(&listing.ci[0].steps[0]).0, "make");
}

#[test]
fn a_step_runs_here_only_when_nothing_in_the_file_says_otherwise() {
    let listing = with_jobs(
        "
  set-around:
    runs-on: ubuntu-latest
    env: {TOKEN: '${{ secrets.T }}', PLAIN: x, FROM: '${{ needs.a.outputs.b }}', REF: '${{ github.head_ref }}'}
    steps:
      - run: make
      - run: curl -H \"$TOKEN\"
      - run: echo ${{ env.PLAIN }}
      - {run: make, env: {TOKEN: none}}
      - run: echo ${FROM}
      - run: echo a=b >> \"$GITHUB_OUTPUT\"
      - run: git diff ${{ github.sha }}
      - run: gh pr list
        env: {GH_TOKEN: '${{ github.token }}'}
  from-a-job:
    runs-on: ubuntu-latest
    env: {DATABASE_URL: '${{ needs.db.outputs.url }}'}
    steps: [{run: npm test}]
  own-runner: {runs-on: [self-hosted, gpu], steps: [{run: make}]}
  own-linux: {runs-on: [self-hosted, linux], steps: [{run: make}]}
  chosen: {runs-on: \"${{ vars.R || 'ubuntu-latest' }}\", steps: [{run: make}]}
  beside: {runs-on: ubuntu-latest, services: {db: {image: x}}, container: 'node:20', steps: [{run: make}]}
  computed:
    runs-on: ubuntu-latest
    needs: plan
    strategy: {matrix: '${{ fromJSON(needs.plan.outputs.all) }}'}
    steps: [{run: 'make ${{ matrix.part }}'}, {run: make}]
",
    );
    let reasons = |name: &str| -> Vec<Vec<Reason>> {
        let steps = &job(&listing, name).steps;
        steps.iter().map(|step| step.because.clone()).collect()
    };
    let secret = Reason::MayReadASecret {
        names: vec![String::from("T")],
    };
    let output = Reason::MayReadAnEarlierOutput {
        names: vec![String::from("needs.a.outputs.b")],
    };
    let value = Reason::MayReadAValueFromGithub {
        names: vec![String::from("github.head_ref")],
    };
    let and_around = |reason: Reason| vec![reason, secret.clone(), output.clone(), value.clone()];
    let only_around = vec![secret.clone(), output.clone(), value.clone()];
    assert_eq!(
        reasons("set-around"),
        [
            only_around.clone(),
            vec![reads_a_secret("T"), output.clone(), value.clone()],
            only_around,
            vec![output.clone(), value.clone()],
            vec![
                needs_an_output("needs.a.outputs.b"),
                secret.clone(),
                value.clone()
            ],
            and_around(needs_a_value("$GITHUB_OUTPUT")),
            and_around(needs_a_value("github.sha")),
            and_around(reads_a_secret("GITHUB_TOKEN")),
        ]
    );
    let from_a_job = &job(&listing, "from-a-job").steps[0];
    assert_eq!(from_a_job.runs_here, RunsHere::CannotTell);
    assert_eq!(
        from_a_job.because,
        [Reason::MayReadAnEarlierOutput {
            names: vec![String::from("needs.db.outputs.url")]
        }]
    );
    let set_around = &job(&listing, "set-around").steps;
    assert_eq!(set_around[0].runs_here, RunsHere::CannotTell);
    assert_eq!(command(&set_around[2]).0, "echo x");
    let on = |labels: &str| {
        vec![vec![Reason::CannotTellTheSystem {
            runners: vec![labels.to_owned()],
        }]]
    };
    assert_eq!(reasons("own-runner"), on("self-hosted, gpu"));
    assert_eq!(reasons("own-linux"), [vec![]]);
    assert_eq!(reasons("chosen"), on("${{ vars.R || 'ubuntu-latest' }}"));
    assert_eq!(
        reasons("beside"),
        [vec![
            Reason::ExpectsServices {
                names: vec![String::from("db")]
            },
            Reason::RunsInAContainer {
                image: String::from("node:20")
            },
        ]]
    );
    assert_eq!(
        reasons("computed (${{ matrix.* }})"),
        [vec![needs_an_output("needs.plan.outputs.all")], vec![]]
    );
}
