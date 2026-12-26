use std::{fs, path::Path};

use super::git_at;

pub(super) fn initialize(root: &Path, files: &[(&str, &str)]) {
    fs::create_dir_all(root).unwrap();
    git_at(root, ["init", "-q", "--template="]).unwrap();
    git_at(root, ["config", "user.name", "Test"]).unwrap();
    git_at(root, ["config", "user.email", "test@example.com"]).unwrap();
    for (path, contents) in files {
        let absolute = root.join(path);
        fs::create_dir_all(absolute.parent().unwrap()).unwrap();
        fs::write(absolute, contents).unwrap();
    }
    git_at(root, ["add", "."]).unwrap();
    git_at(root, ["commit", "-qm", "initial"]).unwrap();
}

pub(super) fn initialize_repository(root: &Path) {
    initialize(
        root,
        &[("src/a.ts", "export function ok(a) { return a; }\n")],
    );
}
