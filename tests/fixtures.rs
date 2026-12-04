use std::process::Command;

#[test]
fn fixtures_fix_to_expected_and_are_idempotent() {
    let dir = std::env::temp_dir().join("ajlint-fixture-test");

    std::fs::create_dir_all(&dir).unwrap();

    for name in ["sample", "cases", "jsx", "layout"] {
        let file = dir.join(format!("{name}.tsx"));

        std::fs::copy(format!("tests/fixtures/{name}.tsx"), &file).unwrap();

        for _ in 0..2 {
            Command::new(env!("CARGO_BIN_EXE_ajlint"))
                .args(["fix", file.to_str().unwrap()])
                .output()
                .unwrap();

            let actual = std::fs::read_to_string(&file).unwrap();
            let expected =
                std::fs::read_to_string(format!("tests/fixtures/{name}.expected.tsx")).unwrap();

            assert_eq!(actual, expected, "{name}");
        }
    }
}
