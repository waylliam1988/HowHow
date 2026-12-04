use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed};

use crate::files::{self, OutputRequest};

mod backup;
mod models;

pub(crate) fn config(cases: u32) -> Config {
    Config {
        cases,
        rng_seed: RngSeed::Fixed(0x484f57484f57),
        failure_persistence: None,
        ..Config::default()
    }
}

proptest! {
    #![proptest_config(config(512))]
    #[test]
    fn history_pages_advance_and_rejoin_unicode(
        words in prop::collection::vec(prop_oneof![Just("a"), Just("中"), Just("🙂"), Just("\r\n")], 0..50),
        limit in 4usize..40,
    ) {
        let text = words.concat();
        let mut request = OutputRequest { output_id: "fixture".into(), offset: 0, limit };
        let mut rebuilt = String::new();
        loop {
            let page = files::output_page(&text, &request).map_err(|error| TestCaseError::fail(error.to_string()))?;
            rebuilt.push_str(page["content"].as_str().expect("output text"));
            if page["complete"] == true {
                prop_assert!(page["next"].is_null());
                break;
            }
            let next: OutputRequest = serde_json::from_value(page["next"].clone())?;
            prop_assert!(next.offset > request.offset && text.is_char_boundary(next.offset));
            prop_assert_eq!(next.offset, rebuilt.len());
            request = next;
        }
        prop_assert_eq!(rebuilt, text);
    }

    #[test]
    fn project_relative_paths_preserve_valid_ordinary_components(a in "[a-z]{1,5}", b in "[a-z]{1,5}", slash in prop_oneof![Just("/"), Just("\\")]) {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let request = format!("{a}{slash}{b}.txt");
        let result = files::resolve_path(&root, &request).map_err(|error| TestCaseError::fail(error.to_string()))?;
        prop_assert_eq!(result, root.join(a).join(format!("{b}.txt")));
    }
}

#[test]
fn bounded_windows_path_syntax() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let rejected = [
        "..",
        "CON",
        "aux",
        "PrN",
        "NUL",
        "COM1",
        "Lpt9",
        "COM¹",
        "lpt²",
        "COM³",
        "bad ",
        "bad.",
        "bad\0name",
        "bad?name",
    ];
    for name in rejected {
        for separator in ["/", "\\"] {
            for prefix in ["", "dir"] {
                let path = if prefix.is_empty() {
                    name.to_owned()
                } else {
                    format!("{prefix}{separator}{name}")
                };
                assert!(
                    files::resolve_path(&root, &path).is_err(),
                    "accepted reserved syntax: {path:?}"
                );
            }
        }
    }
    for name in [
        "COM0", "LPT0", "COM10", "COM⁴", "中文", "file.txt", "./file",
    ] {
        assert!(files::resolve_path(&root, name)?.starts_with(&root));
    }
    Ok(())
}

#[test]
fn byte_pagination_rejects_partial_characters_without_stalling() {
    for (offset, limit) in [(0, 3), (1, 4), (5, 4)] {
        let request = OutputRequest {
            output_id: "fixture".into(),
            offset,
            limit,
        };
        assert!(files::output_page("🙂", &request).is_err());
    }
}
