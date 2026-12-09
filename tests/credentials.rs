//! systemd credentials become environment variables. This file holds one test, so it runs alone
//! in its own process and can set `CREDENTIALS_DIRECTORY` without racing another test.

use std::collections::BTreeMap;

use app::support::credentials;
use proptest::prelude::*;
use proptest::strategy::ValueTree;

fn file_name() -> impl Strategy<Value = String> {
    prop_oneof![
        3 => "[a-z0-9_]{1,12}",
        1 => "[A-Za-z0-9_.-]{1,12}",
    ]
    .prop_filter("a name a file can have", |name| name != "." && name != "..")
}

fn value() -> impl Strategy<Value = String> {
    ("[ -~]{0,16}", prop::sample::select(vec!["", "\n", "\r\n", "\n\n"]))
        .prop_map(|(value, ending)| format!("{value}{ending}"))
}

#[test]
fn credential_files_become_environment_variables() {
    assert!(
        credentials::from_systemd().is_empty(),
        "nothing is read without a credentials directory"
    );

    let root = std::env::temp_dir().join(format!("liquidsrs-credentials-{}", std::process::id()));
    let files = prop::collection::btree_map(file_name(), value(), 0..6);
    let mut runner = proptest::test_runner::TestRunner::default();

    for case in 0..64 {
        let files = files.new_tree(&mut runner).unwrap().current();
        let directory = root.join(case.to_string());
        std::fs::create_dir_all(&directory).unwrap();

        for (name, value) in &files {
            std::fs::write(directory.join(name), value).unwrap();
        }

        // SAFETY: this is the only test in this process, so no other thread reads the environment.
        unsafe { std::env::set_var("CREDENTIALS_DIRECTORY", &directory) };

        let read: BTreeMap<String, String> = credentials::from_systemd().into_iter().collect();
        let expected: BTreeMap<String, String> = files
            .iter()
            .filter(|(name, _)| {
                name.chars()
                    .all(|letter| letter.is_ascii_lowercase() || letter.is_ascii_digit() || letter == '_')
            })
            .map(|(name, value)| {
                (
                    name.to_ascii_uppercase(),
                    value.trim_end_matches(['\r', '\n']).to_owned(),
                )
            })
            .collect();

        assert_eq!(read, expected, "{files:?}");
    }

    // SAFETY: as above.
    unsafe { std::env::set_var("CREDENTIALS_DIRECTORY", root.join("missing")) };
    assert!(credentials::from_systemd().is_empty());

    std::fs::remove_dir_all(&root).unwrap();
}
