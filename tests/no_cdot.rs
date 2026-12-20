use std::fs;
use std::path::Path;

const FORBIDDEN_CDOT: char = '\u{00B7}';

fn scan_path(path: &Path, violations: &mut Vec<String>) {
    if path.is_dir() {
        let Ok(entries) = fs::read_dir(path) else {
            return;
        };
        for entry in entries.flatten() {
            scan_path(&entry.path(), violations);
        }
        return;
    }

    let Ok(content) = fs::read_to_string(path) else {
        return;
    };
    for (line_idx, line) in content.lines().enumerate() {
        if line.contains(FORBIDDEN_CDOT) {
            violations.push(format!("{}:{}: {}", path.display(), line_idx + 1, line));
        }
    }
}

#[test]
fn project_contains_no_cdot() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut violations = Vec::new();

    scan_path(&manifest_dir.join("Cargo.toml"), &mut violations);
    scan_path(&manifest_dir.join("LICENSE"), &mut violations);
    scan_path(&manifest_dir.join("README.md"), &mut violations);
    scan_path(&manifest_dir.join("build.rs"), &mut violations);
    scan_path(&manifest_dir.join("src"), &mut violations);
    scan_path(&manifest_dir.join("tests"), &mut violations);

    assert!(
        violations.is_empty(),
        "Found forbidden U+00B7 (cdot) character(s):\n{}",
        violations.join("\n")
    );
}
