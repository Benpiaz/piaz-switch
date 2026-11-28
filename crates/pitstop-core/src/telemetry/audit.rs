//! A check on the statistics code itself, here and in the app: none of it
//! may reach a login, the vault, a keychain, the network calls made with a
//! login, or anything that names the machine. (The app reads an added
//! account's plan from Piaz Switch's own account list, which holds no
//! login.) Kept in its own file so its list of words is not scanned with
//! the rest.

const SOURCES: [(&str, &str); 8] = [
    ("mod.rs", include_str!("mod.rs")),
    ("contract.rs", include_str!("contract.rs")),
    ("events.rs", include_str!("events.rs")),
    ("policy.rs", include_str!("policy.rs")),
    ("quota.rs", include_str!("quota.rs")),
    ("send.rs", include_str!("send.rs")),
    ("store.rs", include_str!("store.rs")),
    (
        "../../../pitstop-app/src/telemetry.rs",
        include_str!("../../../pitstop-app/src/telemetry.rs"),
    ),
];

const FORBIDDEN: [&str; 14] = [
    "vault",
    "keystore",
    "keychain",
    "crate::provider",
    "crate::engine",
    "crate::usage::Http",
    "UsageApi",
    "access_token",
    "refresh_token",
    "credentials",
    "machine-id",
    "MachineGuid",
    "hostname",
    "Authorization",
];

#[test]
fn no_statistics_code_reaches_a_login_or_names_the_machine() {
    for (file, source) in SOURCES {
        for word in FORBIDDEN {
            assert!(!source.contains(word), "telemetry/{file} mentions `{word}`");
        }
    }
}

#[test]
fn every_statistics_file_is_checked() {
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/telemetry");
    for entry in std::fs::read_dir(here).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        if name == "audit.rs" {
            continue;
        }
        assert!(
            SOURCES.iter().any(|(file, _)| *file == name),
            "telemetry/{name} is not audited"
        );
    }
}
