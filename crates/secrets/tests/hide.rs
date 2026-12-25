#![allow(clippy::unwrap_used, clippy::panic)]

use secrets::{HIDDEN, Secrets, names_a_secret};
use serde_json::json;

const LETTERS: &str = "Ab3dE5gH7jK9mN1pQ3sT5vW7xY9zB1cD3fG5hJ7k";
const S: &str = "SECRETPLACE";

fn hide(text: &str) -> String {
    Secrets::default().hide(text)
}

fn only_the_secret_goes(around: &str, secret: &str) {
    assert!(around.contains(S), "{around}");
    let shown = around.replace(S, HIDDEN);
    assert_eq!(hide(&around.replace(S, secret)), shown);
    assert_eq!(hide(&shown), shown, "hiding again changes nothing");

    let in_json = |text: &str| {
        let mut value = json!({"command": text, "timeout": 5, "note": "as before"});
        Secrets::default().hide_in(&mut value);
        value
    };
    assert_eq!(
        in_json(&around.replace(S, secret)),
        json!({"command": shown, "timeout": 5, "note": "as before"})
    );
}

fn tokens() -> Vec<String> {
    [
        format!("ghp_{}", &LETTERS[..36]),
        format!("github_pat_{LETTERS}"),
        format!("glpat-{}", &LETTERS[..20]),
        format!("xoxb-123456789012-{}", &LETTERS[..24]),
        format!("sk-ant-api03-{LETTERS}"),
        format!("sk_live_{}", &LETTERS[..24]),
        format!("AKIA{}", "Q3ZT7WXY2KLM4NPR"),
        format!("AIza{}", &LETTERS[..35]),
        format!("npm_{}", &LETTERS[..36]),
        format!("hf_{}", &LETTERS[..34]),
        format!(
            "eyJ{}.eyJ{}.{}",
            &LETTERS[..20],
            &LETTERS[..30],
            &LETTERS[..20]
        ),
    ]
    .to_vec()
}

#[test]
fn a_token_with_a_known_prefix_is_hidden_in_a_command_in_json_and_in_a_quoted_string() {
    for token in tokens() {
        for around in [
            "git push https://SECRETPLACE@example.com/a.git main && ls -la",
            "echo SECRETPLACE | gh auth login",
            "echo 'before SECRETPLACE after'",
            "curl -d '{\"a\":\"SECRETPLACE\",\"b\":2}' example.com",
            "printf 'first\\nSECRETPLACE\\nlast'",
            "{\\\"a\\\":\\\"SECRETPLACE\\\"}",
        ] {
            only_the_secret_goes(around, &token);
        }
    }
}

#[test]
fn a_private_key_block_is_hidden_whole_and_a_search_for_one_is_not() {
    let body = format!("{LETTERS}\n{LETTERS}\nAb3=");
    let block = |line: &str| {
        format!(
            "-----BEGIN OPENSSH PRIVATE KEY-----{line}{}{line}-----END OPENSSH PRIVATE KEY-----",
            body.replace('\n', line)
        )
    };
    for line in ["\n", "\\n"] {
        only_the_secret_goes("echo 'SECRETPLACE' > id && chmod 600 id", &block(line));
        only_the_secret_goes("{\"pem\":\"SECRETPLACE\",\"b\":1}", &block(line));
    }
    only_the_secret_goes(
        "cat <<EOF\nSECRETPLACE",
        &format!("-----BEGIN PRIVATE KEY-----\n{body}"),
    );
    let search = "grep -rl -- '-----BEGIN PRIVATE KEY-----' src | wc -l";
    assert_eq!(hide(search), search);
}

#[test]
fn a_password_in_a_url_is_hidden_and_its_user_and_host_are_not() {
    for around in [
        "psql postgres://app:SECRETPLACE@db.example:5432/main -c 'select 1'",
        "{\"url\":\"redis://:SECRETPLACE@cache.example:6379/0\",\"b\":1}",
        "git clone \"https://me:SECRETPLACE@example.com/a/b.git\" there",
    ] {
        only_the_secret_goes(around, "hunter2");
        only_the_secret_goes(around, "p@ss:w0rd");
    }
}

#[test]
fn an_authorization_header_keeps_its_name_and_scheme() {
    for around in [
        "curl -H 'Authorization: Bearer SECRETPLACE' https://example.com/a",
        "curl -H \"authorization: Basic SECRETPLACE\" https://example.com/a",
        "curl -H 'Authorization: SECRETPLACE' https://example.com/a",
        "{\"Authorization\": \"token SECRETPLACE\", \"Accept\": \"*/*\"}",
        "\"{\\\"Authorization\\\": \\\"Bearer SECRETPLACE\\\", \\\"b\\\": 1}\"",
        "headers.set(\"Authorization\", \"Bearer SECRETPLACE\"); send()",
        "headers.set('Proxy-Authorization', 'SECRETPLACE'); send()",
        "headers = [[\"Authorization\", \"Bearer SECRETPLACE\"], [\"Accept\", \"*/*\"]]",
        "headers = [(\"Authorization\", \"SECRETPLACE\"), (\"Accept\", \"*/*\")]",
        "headers.insert(\"Authorization\", HeaderValue::from_static(\"SECRETPLACE\")); send()",
        "\"headers.set(\\\"Authorization\\\", \\\"Bearer SECRETPLACE\\\"); send()\"",
        "Authorization: Bearer SECRETPLACE\nAccept: */*",
    ] {
        only_the_secret_goes(around, "bWU6aHVudGVyMg==");
    }
    let mut value = json!({"headers": {"Authorization": "Bearer hunter2", "Accept": "*/*"}});
    Secrets::default().hide_in(&mut value);
    assert_eq!(
        value,
        json!({"headers": {"Authorization": "Bearer (hidden)", "Accept": "*/*"}})
    );
}

#[test]
fn a_value_assigned_to_a_name_with_a_known_ending_is_hidden() {
    for around in [
        "DB_PASSWORD=SECRETPLACE cargo run --release",
        "export API_TOKEN=SECRETPLACE ; ls",
        "export API_TOKEN=\"SECRETPLACE\" && ls",
        "docker run -e 'CLIENT_SECRET=SECRETPLACE' image:latest",
        "deploy --api-key SECRETPLACE --region here",
        "deploy --password='SECRETPLACE' --region here",
        "deploy --password SECRETPLACE = here",
        "curl -H 'X-Api-Key: SECRETPLACE' https://example.com/a",
        "curl 'https://example.com/a?page=2&access_token=SECRETPLACE' -o out",
        "curl -d '{\"password\": \"SECRETPLACE\", \"user\": \"me\"}' example.com",
        "\"{\\\"password\\\": \\\"SECRETPLACE\\\", \\\"user\\\": \\\"me\\\"}\"",
        "printf 'API_KEY=SECRETPLACE\\nOTHER=1\\n' > settings",
        "os.environ[\"API_KEY\"] = \"SECRETPLACE\"\nmain()",
        "const API_KEY: &str = \"SECRETPLACE\";",
        "don't forget PASSWORD='SECRETPLACE' when you run it",
        "connect(user=me, password=SECRETPLACE , port=1)",
        "password: SECRETPLACE\nuser: me",
        "bash -c \"DB_PASSWORD=SECRETPLACE cargo run --release\"",
        "/usr/bin/zsh -lc 'API_TOKEN=SECRETPLACE cargo test && git push'",
        "{\"command\":\"DB_PASSWORD=SECRETPLACE cargo run --release\"}",
        "[\"bash\",\"-lc\",\"API_TOKEN=SECRETPLACE cargo test\"]",
        "bash -c \"docker run -e 'API_TOKEN=SECRETPLACE' image && ls\"",
        "bash -euo pipefail -c 'API_TOKEN=SECRETPLACE cargo test; ls'",
        "{\"command\":\"API_TOKEN=SECRETPLACE cargo test; ls\"}",
    ] {
        only_the_secret_goes(around, "hunter2");
    }
    for around in [
        "PASSWORD=\"SECRETPLACE\" run",
        "PASSWORD='SECRETPLACE' run",
        "run -e 'PASSWORD=SECRETPLACE' image",
        "run --env=\"PASSWORD=SECRETPLACE\" image",
        "bash -c \"run -e 'PASSWORD=SECRETPLACE' image && ls\"",
        "[\"run\",\"-e\",\"PASSWORD=SECRETPLACE\",\"image\"]",
        "env 'PASSWORD=SECRETPLACE' run",
        "echo 'DB_PASSWORD=SECRETPLACE' >> .env",
        "echo \"DB_PASSWORD=SECRETPLACE\" >> .env",
        "printf '%s\\n' 'DB_PASSWORD=SECRETPLACE' >> .env",
        "fly secrets set 'DB_PASSWORD=SECRETPLACE'",
        "heroku config:set 'DB_PASSWORD=SECRETPLACE' --app here",
        "some-new-tool 'DB_PASSWORD=SECRETPLACE' there",
        "bash -c \"echo 'DB_PASSWORD=SECRETPLACE' >> .env\"",
        "bash deploy.sh -c 'DB_PASSWORD=SECRETPLACE' there",
        "{\"password\":\"SECRETPLACE\",\"b\":1}",
        "echo 'USER=me\nDB_PASSWORD=SECRETPLACE' > .env",
        "echo 'it'\\''s me\nDB_PASSWORD=SECRETPLACE' > .env",
        "echo \"USER=me\nDB_PASSWORD=SECRETPLACE\nPORT=1\" > .env && ls",
        "zsh -lc 'echo '\\''USER=me\nDB_PASSWORD=SECRETPLACE'\\'' > .env && ls'",
        "echo 'password: SECRETPLACE' >> config.yml",
        "echo \"db_password = SECRETPLACE\" >> app.ini",
        "{\"note\":\"password: SECRETPLACE\",\"b\":1}",
        "zsh -lc 'deploy --password '\\''SECRETPLACE'\\'' --region here'",
        "zsh -lc 'python3 -c \"x\" && echo password: '\\''SECRETPLACE'\\'''",
        "zsh -lc 'run password = '\\''SECRETPLACE'\\'' now'",
        "zsh -lc 'run --password '\"'\"'SECRETPLACE'\"'\"' now'",
        "zsh -lc 'run {'\\''password'\\'': '\\''SECRETPLACE'\\''} now'",
        "{\"cmd\":\"zsh -lc 'run --password '\\\\''SECRETPLACE'\\\\'' now'\"}",
        "tr '\\\\' '/' < paths > out && DB_PASSWORD='SECRETPLACE' cargo run",
        "tr '\\' '/' < paths > out && DB_PASSWORD='SECRETPLACE' cargo run",
        "p.replace(\"\\\\\", \"/\"); password = \"SECRETPLACE\"",
        "p.replace(\"\\\\\", \"/\"); headers.set(\"Authorization\", \"Bearer SECRETPLACE\")",
        "\"p.replace(\\\"\\\\\\\\\\\", \\\"/\\\"); password = \\\"SECRETPLACE\\\"\"",
        "zsh -lc 'tr '\\''\\'\\'' '\\''/'\\'' && echo '\\''DB_PASSWORD=SECRETPLACE'\\'' >> f'",
        "{\"note\":\"x('\\\\''); echo \\\"DB_PASSWORD=\\\"'SECRETPLACE' >> f\"}",
        "zsh -lc 'say '\\''it\\'\\''s'\\''; DB_PASSWORD='\\''SECRETPLACE'\\'' run'",
        "s.split('\\''); password = 'SECRETPLACE'; done()",
        "{\"cmd\":\"echo 'DB_PASSWORD='\\\"SECRETPLACE\\\" >> .env\",\"b\":1}",
        "zsh -lc 'echo '\\''DB_PASSWORD='\\'''\\''SECRETPLACE'\\'' >> .env'",
        "DB_PASSWORD = \"\"\"SECRETPLACE\"\"\"\nmain()",
        "DB_PASSWORD=\"\"\"SECRETPLACE\"\"\"\nmain()",
        "password = '''SECRETPLACE'''\nmain()",
        "{\"content\":\"DB_PASSWORD = \\\"\\\"\\\"SECRETPLACE\\\"\\\"\\\"\\nmain()\"}",
        "{\"content\":\"password = '''SECRETPLACE'''\\nmain()\"}",
        "headers = {\"Authorization\": \"\"\"Bearer SECRETPLACE\"\"\"}",
        "DB_PASSWORD = \"\"\"SECRETPLACE\nmain()",
        "[\"deploy\",\"--password\",\"SECRETPLACE\",\"--region\",\"here\"]",
        "[\n  \"deploy\",\n  \"--password\",\n  \"SECRETPLACE\"\n]",
        "\"[\\\"deploy\\\",\\\"--password\\\",\\\"SECRETPLACE\\\"]\"",
    ] {
        only_the_secret_goes(around, "correct horse; battery & staple");
    }
    for around in [
        "echo 'DB_PASSWORD=SECRETPLACE' >> .env",
        "printf '%s\\n' 'DB_PASSWORD=SECRETPLACE' >> .env",
        "{\"note\":\"DB_PASSWORD=SECRETPLACE\",\"b\":1}",
        "git commit -m 'DB_PASSWORD=SECRETPLACE'",
        "DB_PASSWORD=SECRETPLACE",
        "cat > /srv/app/.env <<'EOF'\nDB_PASSWORD=SECRETPLACE\nEOF",
        "printf 'USER=me\\nDB_PASSWORD=SECRETPLACE\\n' > .env",
        "{\"content\":\"USER=me\\nDB_PASSWORD=SECRETPLACE\\nPORT=1\"}",
        "USER=me\nexport DB_PASSWORD=SECRETPLACE\nPORT=1\n",
        "bash -c 'DB_PASSWORD=SECRETPLACE cargo test'",
        "zsh -lc 'echo '\\''DB_PASSWORD=SECRETPLACE'\\'' >> .env'",
        "zsh -lc 'DB_PASSWORD='\\''SECRETPLACE'\\'' cargo test'",
        "curl -H 'Authorization: Bearer SECRETPLACE' example.com",
    ] {
        only_the_secret_goes(around, "p&ssw0rd");
        only_the_secret_goes(around, "ab;cd(ef");
        only_the_secret_goes(around, "a|b<c>d)e,f=g]h}i`j");
    }
    only_the_secret_goes("echo 'PASSWORD=SECRETPLACE' >> .env", "it'\\''s here");
    only_the_secret_goes("echo 'PASSWORD=SECRETPLACE' >> .env", "it'\"'\"'s here");
    only_the_secret_goes("echo \"PASSWORD=SECRETPLACE\" >> .env", "a\\\"b & x=c");
    only_the_secret_goes("echo 'USER=me PASSWORD=SECRETPLACE' >> .env", "a b=c&d=e");
    only_the_secret_goes("bash -c \"PASSWORD=SECRETPLACE run\" && echo 'x'", "it's");
    only_the_secret_goes("echo 'PASSWORD=SECRETPLACE", "p&ss w0rd");
    only_the_secret_goes("PASSWORD=SECRETPLACE run", "it\\'s\\ here");
    only_the_secret_goes("PASSWORD=SECRETPLACE run", "'it'\\''s here'");
}

#[test]
fn a_value_whose_end_is_unclear_goes_up_to_the_next_white_space_or_the_closing_quote() {
    for (text, shown) in [
        ("API_TOKEN=abc;cargo test", "API_TOKEN=(hidden) test"),
        ("rg 'API_KEY=|API_TOKEN=' src", "rg 'API_KEY=(hidden)' src"),
        (
            "curl 'https://example.com/a?access_token=abc&page=2' -o out",
            "curl 'https://example.com/a?access_token=(hidden)' -o out",
        ),
        (
            "ssh host 'API_TOKEN=abc cargo test' && ls",
            "ssh host 'API_TOKEN=(hidden)' && ls",
        ),
        (
            "echo 'USER=me\nDB_PASSWORD=ab;cd(ef' >> .env && echo 'all done'",
            "echo 'USER=me\nDB_PASSWORD=(hidden)' >> .env && echo 'all done'",
        ),
        (
            "echo 'DB_PASSWORD='\"a b\" >> .env\nls",
            "echo 'DB_PASSWORD='\"(hidden)\" >> .env\nls",
        ),
        (
            "echo 'DB_PASSWORD='hunter2 >> .env && echo 'done'",
            "echo 'DB_PASSWORD='(hidden) >> .env && echo 'done'",
        ),
        (
            "bash -c \"echo 'DB_PASSWORD='hunter2\" && cargo test && echo \"done\"",
            "bash -c \"echo 'DB_PASSWORD='(hidden)\" && cargo test && echo \"done\"",
        ),
        (
            "say 'and \"DB_PASSWORD=\"correct horse\" then",
            "say 'and \"DB_PASSWORD=\"(hidden)\" then",
        ),
        (
            "PASSWORD=\"ab\\\\\" run && echo \"done\"",
            "PASSWORD=\"(hidden)\" run && echo \"done\"",
        ),
        (
            "zsh -lc 'echo '\\''DB_PASSWORD='\\''hunter2 >> f && echo '\\''done'\\'''",
            "zsh -lc 'echo '\\''DB_PASSWORD='\\''(hidden) >> f && echo '\\''done'\\'''",
        ),
        (
            "PASSWORD='ab\\' run\necho 'done'",
            "PASSWORD='(hidden)' run\necho 'done'",
        ),
        (
            "echo 'it'\\''TOKEN=a b'\nls; echo 'c'\\''d'",
            "echo 'it'\\''TOKEN=(hidden)'\nls; echo 'c'\\''d'",
        ),
        ("PASSWORD=a${b run it", "PASSWORD=(hidden) run it"),
        (
            "{\"pin_token\":5432,\"note\":\"stays\"}",
            "{\"pin_token\":(hidden),\"note\":\"stays\"}",
        ),
        (
            "connect(password=\"a b\", port=1); PASSWORD='a b';ls",
            "connect(password=\"(hidden)\", port=1); PASSWORD='(hidden)';ls",
        ),
    ] {
        assert_eq!(hide(text), shown);
        assert_eq!(hide(shown), shown, "hiding again changes nothing");
    }
}

#[test]
fn a_value_of_quoted_and_unquoted_parts_is_hidden_up_to_the_white_space_outside_its_quotes() {
    for around in [
        "DB_PASSWORD=SECRETPLACE cargo run && echo \"x y\"",
        "bash -c \"DB_PASSWORD=SECRETPLACE cargo run\" && echo \"x y\"",
        "{\"command\":\"DB_PASSWORD=SECRETPLACE cargo run\",\"b\":\"x y\"}",
        "{\"command\":\"DB_PASSWORD=SECRETPLACE cargo run && echo \\\"x y\\\"\"}",
        "{\"command\":\"zsh -lc 'DB_PASSWORD=SECRETPLACE cargo run'\",\"b\":1}",
        "bash -c \"deploy --password SECRETPLACE --region here\"",
        "{\"command\":\"DB_PASSWORD=SECRETPLACE\\ncargo run\"}",
        "{\"command\":\"DB_PASSWORD=SECRETPLACE\"}",
    ] {
        for secret in [
            "\\\"abc\\\"def",
            "abc\\\"def ghi\\\"",
            "abc\\\" def ghi\\\"jkl",
            "\\\"abc d\\\"ef\\\"g h\\\"",
        ] {
            only_the_secret_goes(around, secret);
        }
    }
    for around in [
        "DB_PASSWORD=SECRETPLACE cargo run && echo \"x y\"",
        "zsh -lc 'DB_PASSWORD=SECRETPLACE cargo run' && echo \"x y\"",
    ] {
        for secret in ["\"abc\"def", "abc\"def ghi\"", "abc\" def\"\"g h\""] {
            only_the_secret_goes(around, secret);
        }
    }
    for around in [
        "zsh -lc 'DB_PASSWORD=SECRETPLACE cargo run'",
        "zsh -lc 'DB_PASSWORD=SECRETPLACE cargo run '\\''x y'\\'' z' && ls",
        "zsh -lc 'bash -c \"DB_PASSWORD=SECRETPLACE cargo run\"'",
        "{\"cmd\":\"zsh -lc 'DB_PASSWORD=SECRETPLACE cargo run'\"}",
    ] {
        for secret in [
            "ab'\\''c d'\\''",
            "ab'\\''c d'\\''e",
            "'\\''ab c'\\''d",
            "ab'\"'\"'c d'\"'\"'e",
        ] {
            only_the_secret_goes(around, secret);
        }
    }
    only_the_secret_goes("bash -c \"PASSWORD=SECRETPLACE run\" && ls", "a\\\"b");
    only_the_secret_goes(
        "bash -c \"PASSWORD=SECRETPLACE run\" && ls",
        "\\\"abc d\\\"'e f'g",
    );
    only_the_secret_goes("PASSWORD=SECRETPLACE run --msg don\\'t", "it\\'s");
    only_the_secret_goes("PASSWORD=SECRETPLACE run \\\"x\\\"", "a\\\"b");
    only_the_secret_goes("please set password: `SECRETPLACE` there", "hunter2");
    only_the_secret_goes("The `user` has the password:`SECRETPLACE` now", "hunter2");
}

#[test]
fn a_value_is_hidden_whatever_character_it_starts_with() {
    for secret in ["~x9Kp2vQ", "=x9Kp2vQ", ">x9Kp2vQ"] {
        only_the_secret_goes("DB_PASSWORD=SECRETPLACE cargo run", secret);
        only_the_secret_goes("echo 'DB_PASSWORD=SECRETPLACE' >> .env", secret);
    }
    for secret in ["$ecr3tpw", "$ecr3tpw horse", "$(x9Kp"] {
        only_the_secret_goes("echo 'DB_PASSWORD=SECRETPLACE' >> .env", secret);
        only_the_secret_goes("curl -H 'Authorization: SECRETPLACE' example.com", secret);
    }
    for secret in ["$PREFIX horse", "$(pass show db) horse"] {
        only_the_secret_goes("echo \"DB_PASSWORD=SECRETPLACE\" >> .env", secret);
    }
    only_the_secret_goes("echo 'DB_PASSWORD='SECRETPLACE >> .env", "hunter2");
    let mut value = json!({"password": "$ecr3tpw", "Authorization": "Bearer $ecr3tpw"});
    Secrets::default().hide_in(&mut value);
    assert_eq!(
        value,
        json!({"password": HIDDEN, "Authorization": "Bearer (hidden)"})
    );
}

#[test]
fn a_secret_that_starts_with_a_dollar_is_hidden_where_no_shell_expands_it() {
    for around in [
        "psql 'postgres://app:SECRETPLACE@db.example/main'",
        "{\"url\":\"postgres://app:SECRETPLACE@db.example/main\"}",
        "curl -d '{\"url\":\"postgres://app:SECRETPLACE@db.example/main\"}' example.com",
        "{\"Authorization\": \"SECRETPLACE\"}",
        "{\"Authorization\": \"Bearer SECRETPLACE\"}",
        "headers.set('Proxy-Authorization', 'SECRETPLACE')",
        "[\"deploy\",\"--password\",\"SECRETPLACE\"]",
    ] {
        only_the_secret_goes(around, "$ecr3tpw");
    }
    let mut value = json!({
        "url": "postgres://app:$ecr3tpw@db.example/main",
        "from": "postgres://app:${DB_PASS}@db.example/main",
        "command": "psql \"postgres://app:$DB_PASS@db.example/main\"",
    });
    Secrets::default().hide_in(&mut value);
    assert_eq!(
        value,
        json!({
            "url": "postgres://app:(hidden)@db.example/main",
            "from": "postgres://app:${DB_PASS}@db.example/main",
            "command": "psql \"postgres://app:$DB_PASS@db.example/main\"",
        })
    );
}

#[test]
fn in_a_json_list_the_item_after_a_flag_with_a_known_ending_is_hidden() {
    let mut value = json!({
        "args": ["deploy", "--password", "hunter2", "--api-key", "--region", "here"],
        "names": ["password", "user"],
    });
    Secrets::default().hide_in(&mut value);
    assert_eq!(
        value,
        json!({
            "args": ["deploy", "--password", HIDDEN, "--api-key", "--region", "here"],
            "names": ["password", "user"],
        })
    );
}

#[test]
fn a_quote_that_is_closed_or_never_closes_hides_nothing_far_from_the_value() {
    for around in [
        "echo 'A=1\nB=2' > f && API_TOKEN=SECRETPLACE cargo test && git push",
        "bash -c '\nset -e\nAPI_TOKEN=SECRETPLACE cargo test\n' && git push",
        "zsh -lc 'echo '\\''a'\\'' && API_TOKEN=SECRETPLACE cargo test'",
        "the users' files\nAPI_TOKEN=SECRETPLACE cargo test\necho 'x'",
        "'tis said\nAPI_TOKEN=SECRETPLACE cargo test\necho 'x'",
        "PASSWORD='SECRETPLACE\ncargo test",
    ] {
        only_the_secret_goes(around, "hunter2");
    }
    only_the_secret_goes("'tis said\necho 'PASSWORD=SECRETPLACE' > f", "a b");
}

#[test]
fn in_json_a_field_with_a_known_ending_is_hidden_whatever_its_value_looks_like() {
    let mut value = json!({
        "env": {"DB_PASSWORD": "a \"b\"\nc", "PIN_SECRET": 5432, "EMPTY_TOKEN": "", "FROM_TOKEN": "${CI_TOKEN}"},
        "key": "a-key-of-the-tool",
        "max_tokens": 5,
    });
    Secrets::default().hide_in(&mut value);
    assert_eq!(
        value,
        json!({
            "env": {"DB_PASSWORD": HIDDEN, "PIN_SECRET": HIDDEN, "EMPTY_TOKEN": "", "FROM_TOKEN": "${CI_TOKEN}"},
            "key": "a-key-of-the-tool",
            "max_tokens": 5,
        })
    );
}

#[test]
fn text_that_only_looks_random_or_only_names_a_secret_stays() {
    for text in [
        "git show 0e82f7780f4f4c1bb9f6a7a3c1de5a90b7c2d413",
        "checksum = \"8c3f4e0a5d2b7f6e9a1c4d3b2e5f8a7c6b9d0e1f2a3b4c5d6e7f8a9b0c1d2e3f\"",
        "\"integrity\": \"sha512-v2kDEe57lecTulaDIuNTPy3Ry4gLGJ6Z1O3vE1krgXZNrsQ+LFTGHVxVjcXPs17LhbZVGedAJv8XZ1tvj5FvSg==\"",
        "cat .wf/work/unit-249-a1/01a299c3-e474-7deb-8784-00b5953fbf3b/out.jsonl",
        "ls /home/someone/Documents/a-long-project-name/target/debug/deps/libserde-0f3a9c7be1d24586.rlib",
        "docker pull docker://alpine:3.19@sha256:8c3f4e0a5d2b7f6e9a1c4d3b2e5f8a7c",
        "curl http://localhost:8080/a@b git@example.com:a/b.git",
        "API_TOKEN=$CI_TOKEN DB_PASSWORD=$(pass show db) run",
        "curl -H \"Authorization: Bearer $API_TOKEN\" -H \"X-Api-Key: ${API_KEY}\" example.com",
        "TOKEN= gh api user; [ \"$TOKEN\" == \"\" ] && echo 'no token'",
        "line.split(\"token=\")[1]; text.find('password: ')",
        "let tokens = tokenize(source); map[key] = 1; monkey=2",
        "bearer of bad news-for-everyone-involved",
        "the task-list-of-things-to-finish-in-2026 is long",
        "Token::Key, if token == other",
        "add authorization, then run the tests",
        "git commit -m \"Check authorization, then land\"",
        "rename \"authorization\", then run the tests",
        "[\"commit\",\"-m\",\"Check authorization\",\"--amend\"]",
        "echo \"API_TOKEN=\"$CI_TOKEN >> .env\ncargo test\ngit push",
        "echo \"API_TOKEN=\"$CI_TOKEN >> .env\ncargo test\necho \"done\"",
        "rg \"PASSWORD='\" src\ncargo test",
        "rg \"PASSWORD='\" src\necho 'done'",
        "rg \"Authorization: '\" src\ncargo test",
        "zsh -lc 'API_TOKEN=$CI_TOKEN run'",
        "echo \"DB_PASSWORD=$(pass show db)\" >> .env",
        "rg '\"password\": ' src; [ \"$TOKEN\" =~ x ]",
        "bash -c \"env | grep 'API_TOKEN='\" && cargo test && echo \"done\"",
        "bash -c \"env | grep 'API_TOKEN='\"\ncargo test\necho \"done\"",
        "{\"cmd\":\"rg 'API_TOKEN='\",\"workdir\":\"/srv/app\"}",
        "zsh -lc 'env | grep '\\''API_TOKEN='\\''' && cargo test && echo 'done'",
        "password = \"\"\nmain(\"x\")",
        "password = ''\nmain('x')",
        "echo \"API_TOKEN=\"\"\" >> .env && cargo test",
        "[\"password\",\"user\"]",
        "[\"deploy\",\"--password\",\"--region\",\"here\"]",
        "psql \"postgres://app:$DB_PASS@db.example/main\"",
        "psql 'postgres://app:${DB_PASS}@db.example/main'",
        "bash -c 'psql postgres://app:$DB_PASS@db.example/main'",
        "{\"command\":\"psql postgres://app:$DB_PASS@db.example/main\"}",
        "{\"Authorization\": \"Bearer ${API_TOKEN}\"}",
        "allowedHeaders: [\"Authorization\", \"Content-Type\"]",
        "The `password:` field is wrong.\nPlease fix it, then run `cargo test`",
        "Send the `Authorization:` header and look at `docs/api.md`",
        "Set `user` and the `password:` field, then run `cargo test`",
        "git commit -m \"The \\`password:\\` and \\`Authorization:\\` fields\" && echo \"\\`x\\`\"",
        "allow_headers=[\"Accept\", \"Authorization\", \"X-Request-Id\"]",
    ] {
        assert_eq!(hide(text), text);
        assert_eq!(hide(&json!(text).to_string()), json!(text).to_string());
    }
}

const ENV_FILE: &str = "# settings
export PHRASE=plum-otter-lantern # said once
QUOTED=\"quiet \\\"maple\\\" drum\"
SINGLE='amber fjord kite'
DATABASE_URL=postgres://app:hunter2@localhost/main
SHORT_PASSWORD=swordf
VERBOSE=true
PORT=5432
RUN_TOKEN=true
PIN_KEY=5432
MODE=development
HOST=localhost
BASE_URL=http://localhost:8080
DATA_DIR=/srv/data/of/the/app
";

#[test]
fn a_value_from_an_env_file_is_hidden_wherever_it_appears_and_an_ordinary_one_is_not() {
    let secrets = Secrets::of_env_files([ENV_FILE]);
    for (text, shown) in [
        ("login plum-otter-lantern now", "login (hidden) now"),
        ("a?b=plum-otter-lantern&c=1", "a?b=(hidden)&c=1"),
        ("say 'amber fjord kite'!", "say '(hidden)'!"),
        ("say quiet \"maple\" drum", "say (hidden)"),
        (
            "{\"a\":\"quiet \\\"maple\\\" drum\"}",
            "{\"a\":\"(hidden)\"}",
        ),
        ("PGPASS=hunter2 and swordf", "PGPASS=(hidden) and (hidden)"),
    ] {
        assert_eq!(secrets.hide(text), shown);
    }
    let ordinary = "run --verbose true -p 5432 --mode development http://localhost:8080 /srv/data/of/the/app # settings said once";
    assert_eq!(secrets.hide(ordinary), ordinary);
    assert_eq!(format!("{secrets:?}").matches("otter").count(), 0);
}

#[test]
fn an_env_value_inside_a_longer_secret_or_across_its_end_leaves_no_part_of_it() {
    let token = format!("ghp_{}", &LETTERS[..36]);
    let secrets = Secrets::of_env_files([format!(
        "PART={}\nPHRASE='correct horse battery'\n",
        &LETTERS[4..20]
    )
    .as_str()]);
    assert_eq!(
        secrets.hide(&format!("a {token} b")),
        "a (hidden) b",
        "{token}"
    );
    assert_eq!(
        secrets.hide("password: correct horse battery, then"),
        "password: (hidden), then"
    );
}

#[test]
fn the_values_of_two_places_are_hidden_together() {
    let of = |text: &str| Secrets::of_env_files([text]);
    let both = of("A=plum-otter-lantern").and(&of("A=quiet-maple-drum"));
    assert_eq!(
        both.hide("plum-otter-lantern, quiet-maple-drum, amber"),
        "(hidden), (hidden), amber"
    );
}

#[test]
fn a_setting_is_secret_by_the_ending_of_its_name() {
    for name in [
        "GH_TOKEN",
        "KEY",
        "api_key",
        "apiKey",
        "X-Api-Key",
        "db.password",
    ] {
        assert!(names_a_secret(name), "{name}");
    }
    for name in ["TOKENS", "key", "Key", "monkey", "KEYBOARD", "PATH"] {
        assert!(!names_a_secret(name), "{name}");
    }
}
