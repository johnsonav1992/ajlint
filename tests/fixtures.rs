use std::process::Command;

#[test]
fn fix_matches_expected_and_is_idempotent() {
    let dir = std::env::temp_dir().join("ajlint-fixture-test");
    let file = dir.join("sample.tsx");

    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy("tests/fixtures/sample.tsx", &file).unwrap();

    for _ in 0..2 {
        Command::new(env!("CARGO_BIN_EXE_ajlint"))
            .args(["fix", file.to_str().unwrap()])
            .output()
            .unwrap();

        let actual = std::fs::read_to_string(&file).unwrap();
        let expected = std::fs::read_to_string("tests/fixtures/sample.expected.tsx").unwrap();

        assert_eq!(actual, expected);
    }
}
