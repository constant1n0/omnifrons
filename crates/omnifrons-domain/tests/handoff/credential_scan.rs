//! Secret rules for handoff candidates: credential path rules and the
//! content check (`scrub_secrets` applied to text content).

use omnifrons_domain::handoff::credential_scan::{
    BINARY_SNIFF_BYTES, ContentScan, CredentialPathRule, credential_path_rule, scan_content,
};
use omnifrons_domain::handoff::manifest::RepoPath;

fn rule(path: &str) -> Option<CredentialPathRule> {
    credential_path_rule(&RepoPath::new(path).expect("a valid path"))
}

#[test]
fn dotenv_files_match_except_the_conventional_templates() {
    for path in [
        ".env",
        "config/.env",
        ".ENV",
        ".env.local",
        "app/.env.production",
    ] {
        assert_eq!(rule(path), Some(CredentialPathRule::DotEnv), "{path}");
    }
    for path in [
        ".env.example",
        ".env.sample",
        ".env.template",
        "env",
        "my.env",
        ".envrc",
    ] {
        assert_eq!(rule(path), None, "{path}");
    }
}

#[test]
fn ssh_private_key_names_match_but_public_keys_and_ordinary_id_files_do_not() {
    for path in [
        "id_rsa",
        ".ssh/id_ed25519",
        "id_dsa",
        "id_ecdsa",
        "id_ecdsa_sk",
        "id_ed25519_sk",
        "id_xmss",
        "id_rsa_github",
        "keys/id_ed25519-old",
        "id_rsa.bak",
        "ID_RSA",
    ] {
        assert_eq!(
            rule(path),
            Some(CredentialPathRule::SshPrivateKey),
            "{path}"
        );
    }
    for path in [
        "id_rsa.pub",
        ".ssh/id_ed25519.pub",
        "id_map.rs",
        "src/id_generator.py",
        "id_",
        "my_id_rsa",
        "id_rsakey",
    ] {
        assert_eq!(rule(path), None, "{path}");
    }
}

#[test]
fn key_material_extensions_match() {
    for path in [
        "cert.pem",
        "tls/server.key",
        "store.p12",
        "store.pfx",
        "app.jks",
        "release.keystore",
        "putty.ppk",
        "CERT.PEM",
    ] {
        assert_eq!(rule(path), Some(CredentialPathRule::KeyMaterial), "{path}");
    }
    for path in ["key.rs", "keys.json", "monkey", "pem", "src/pem.rs"] {
        assert_eq!(rule(path), None, "{path}");
    }
}

#[test]
fn credential_store_files_match() {
    for path in [
        ".netrc",
        "_netrc",
        ".git-credentials",
        ".pgpass",
        ".pypirc",
        "web/.htpasswd",
    ] {
        assert_eq!(
            rule(path),
            Some(CredentialPathRule::CredentialStore),
            "{path}"
        );
    }
    assert_eq!(rule("netrc.md"), None);
}

#[test]
fn credential_path_rules_have_stable_tokens() {
    for (rule, token) in [
        (CredentialPathRule::DotEnv, "dot-env"),
        (CredentialPathRule::SshPrivateKey, "ssh-private-key"),
        (CredentialPathRule::KeyMaterial, "key-material"),
        (CredentialPathRule::CredentialStore, "credential-store"),
    ] {
        assert_eq!(rule.as_str(), token);
        assert_eq!(CredentialPathRule::parse(token), Some(rule));
    }
    assert_eq!(CredentialPathRule::parse("other"), None);
}

const HEX40: &str = "0123456789abcdef0123456789abcdef01234567";

#[test]
fn a_secret_labelled_40_hex_value_is_secret_shaped() {
    let line = format!("TOKEN={HEX40}\n");
    assert_eq!(scan_content(line.as_bytes()), ContentScan::SecretShaped);
}

#[test]
fn a_quoted_secret_labelled_40_hex_value_is_secret_shaped() {
    let line = format!("api_key: \"{HEX40}\"\n");
    assert_eq!(scan_content(line.as_bytes()), ContentScan::SecretShaped);
}

#[test]
fn the_key_forms_of_json_ini_and_tab_separated_files_are_secret_shaped() {
    for text in [
        // A quoted JSON key and value.
        format!("{{\"token\": \"{HEX40}\"}}\n"),
        format!("{{ \"auth_token\" : \"{HEX40}\" }}\n"),
        // Spaces around the separator.
        format!("token = {HEX40}\n"),
        format!("API_KEY  =  {HEX40}\n"),
        // A tab around or after the separator.
        format!("TOKEN=\t{HEX40}\n"),
        format!("TOKEN\t=\t{HEX40}\n"),
        format!("password:\t{HEX40}\n"),
        // A key that only contains a secret part.
        format!("github_client_secret={HEX40}\n"),
    ] {
        assert_eq!(
            scan_content(text.as_bytes()),
            ContentScan::SecretShaped,
            "{text:?}"
        );
    }
}

#[test]
fn unlabelled_git_object_ids_and_integrity_values_stay_clean() {
    let integrity = format!("\"integrity\": \"sha256-{}=\"\n", "A".repeat(43));
    for text in [
        format!("fixed in {HEX40} upstream\n"),
        format!("\"resolved\": \"git+https://example.com/r.git#{HEX40}\"\n"),
        format!("commit {HEX40}\n"),
        format!("author: {HEX40}\n"),
        integrity,
    ] {
        assert_eq!(scan_content(text.as_bytes()), ContentScan::Clean, "{text}");
    }
}

#[test]
fn text_content_is_scanned_with_the_scrub_secrets_heuristic() {
    assert_eq!(scan_content(b""), ContentScan::Clean);
    assert_eq!(scan_content(b"fn main() {}\n"), ContentScan::Clean);
    let digest = format!("checksum = \"{}\"\n", "ab".repeat(32));
    assert_eq!(scan_content(digest.as_bytes()), ContentScan::Clean);
    let token = format!("TOKEN=ghp_{}\n", "a1B2".repeat(9));
    assert_eq!(scan_content(token.as_bytes()), ContentScan::SecretShaped);
    assert_eq!(
        scan_content(b"Authorization: Bearer abc.def\n"),
        ContentScan::SecretShaped
    );
    // Not UTF-8 (Latin-1) but no NUL: still text, read lossily.
    let mut latin1 = b"caf\xe9 ".to_vec();
    latin1.extend_from_slice(token.as_bytes());
    assert_eq!(scan_content(&latin1), ContentScan::SecretShaped);
}

#[test]
fn content_with_a_nul_in_its_first_8000_bytes_is_binary_and_not_text_scanned() {
    assert_eq!(BINARY_SNIFF_BYTES, 8000);
    let mut binary = format!("ghp_{}", "a1B2".repeat(9)).into_bytes();
    binary.push(0);
    assert_eq!(scan_content(&binary), ContentScan::Binary);
    let mut late_nul = vec![b' '; BINARY_SNIFF_BYTES];
    late_nul.push(0);
    assert_eq!(
        scan_content(&late_nul),
        ContentScan::Clean,
        "git's sniff window"
    );
    let mut edge = vec![b' '; BINARY_SNIFF_BYTES - 1];
    edge.push(0);
    assert_eq!(scan_content(&edge), ContentScan::Binary);
}

#[test]
fn a_git_object_id_and_a_subresource_integrity_value_are_not_secret_shaped() {
    let sha1 = "3f2a9c1e0b7d4a6f8e2c5b1d9a7f3e6c4b2a1d0e";
    let lock = format!(
        "source = \"git+https://github.com/owner/repo?rev={sha1}#{sha1}\"\ncommit {sha1}\n"
    );
    assert_eq!(scan_content(lock.as_bytes()), ContentScan::Clean);
    let b64 = format!("{}{}==", "Ab3+/9xZ".repeat(10), "Qr3+/9");
    assert_eq!(b64.len(), 88);
    let npm = format!("\"integrity\": \"sha512-{b64}\",\n");
    assert_eq!(scan_content(npm.as_bytes()), ContentScan::Clean);
}

#[test]
fn shapes_near_a_git_object_id_or_an_integrity_value_stay_secret_shaped() {
    let sha1 = "3f2a9c1e0b7d4a6f8e2c5b1d9a7f3e6c4b2a1d0e";
    for text in [
        format!("{sha1}f"),
        sha1.to_uppercase(),
        format!("x{sha1}"),
        format!("sha512-{} sk-ant-{}", "Ab3+/9xZ".repeat(11), "a1B2c3D4e5"),
        format!("sha512-{}", "A".repeat(120)),
    ] {
        assert_eq!(
            scan_content(text.as_bytes()),
            ContentScan::SecretShaped,
            "{text}"
        );
    }
}
