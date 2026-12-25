#![allow(clippy::unwrap_used, clippy::panic)]

use secrets::{Kind, Secrets, sure_secrets_in};

const LETTERS: &str = "Ab3dE5gH7jK9mN1pQ3sT5vW7xY9zB1cD3fG5hJ7k";

fn kinds(text: &str) -> Vec<(Kind, usize)> {
    sure_secrets_in(text)
        .into_iter()
        .map(|found| (found.kind, found.lines_before))
        .collect()
}

#[test]
fn each_kind_is_told_once_with_the_lines_before_it() {
    let token = format!("ghp_{}", &LETTERS[..36]);
    for (text, kind) in [
        (format!("let a = \"{token}\";"), Kind::Token),
        (format!("API_TOKEN={token}"), Kind::Token),
        (
            format!("-----BEGIN PRIVATE KEY-----\n{LETTERS}\n{LETTERS}\n-----END PRIVATE KEY-----"),
            Kind::PrivateKey,
        ),
        (
            String::from("url = postgres://app:sw0rdfish@db.internal/main"),
            Kind::PasswordInAUrl,
        ),
        (
            format!("curl -H 'Authorization: Bearer {LETTERS}' a.internal"),
            Kind::AuthorizationHeader,
        ),
        (
            format!("api_key: \"{}\"", &LETTERS[..20]),
            Kind::AssignedValue,
        ),
        (
            format!("DB_PASSWORD={}", &LETTERS[..20]),
            Kind::AssignedValue,
        ),
    ] {
        let text = format!("first\nsecond\n{text}\nlast");
        assert_eq!(kinds(&text), [(kind, 2)], "{text}");
        let found = &sure_secrets_in(&text)[0];
        let secret = &text[found.at.clone()];
        assert!(!Secrets::default().hide(&text).contains(secret), "{text}");
    }
}

#[test]
fn code_that_only_names_a_secret_a_public_key_and_a_checksum_are_none() {
    for text in [
        "let token = lexer.next_token(source)?;",
        "let api_key = settings.sha256_key_of(user);",
        "const token = base64EncodedTokenOf",
        "password = \"hunter2\"",
        "API_KEY=your-api-key-goes-here",
        "cache_key = \"8c3f4e0a5d2b7f6e9a1c4d3b2e5f8a7c\"",
        "checksum = \"8c3f4e0a5d2b7f6e9a1c4d3b2e5f8a7c6b9d0e1f2a3b4c5d6e7f8a9b0c1d2e3f\"",
        "\"integrity\": \"sha512-v2kDEe57lecTulaDIuNTPy3Ry4gLGJ6Z1O3vE1krgXZNrsQ+LFTGHVxVjcXPs17LhbZVGedAJv8XZ1tvj5FvSg==\"",
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAb3dE5gH7jK9mN1pQ3sT5vW7xY9zB1cD3fG5hJ7kAb3 me@example",
        "-----BEGIN PRIVATE KEY-----\n...\n-----END PRIVATE KEY-----",
        "GH_TOKEN=ghp_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "postgres://postgres:postgres@db.internal/main",
        "postgres://app:sw0rdfish@localhost:5432/main",
        "API_TOKEN=${{ secrets.API_TOKEN_2_OF_3 }}",
        "curl -H \"Authorization: Bearer $API_TOKEN\" a.internal",
    ] {
        assert_eq!(kinds(text), [], "{text}");
    }
}
