#![cfg(unix)]

use std::{fs, os::unix::fs::PermissionsExt, process::Command};

mod support;
use support::{RepositoryFixture, git};

#[test]
fn fixtures_ignore_user_git_templates() {
    if std::env::var_os("OPCORE_TEMPLATE_TEST_CHILD").is_some() {
        let fixture = RepositoryFixture::new(&[("app.ts", "export const app = 1;\n")]);
        assert!(!fixture.repo().join(".git/hooks/pre-commit").exists());
        fixture.write("app.ts", "export const app = 2;\n");
        git(fixture.repo(), &["add", "."]);
        git(fixture.repo(), &["commit", "-qm", "second fixture commit"]);
        return;
    }

    let root = tempfile::tempdir().unwrap();
    let template = root.path().join("template");
    fs::create_dir_all(template.join("hooks")).unwrap();
    let hook = template.join("hooks/pre-commit");
    fs::write(&hook, "#!/bin/sh\nexit 91\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let config = root.path().join("gitconfig");
    let configured = Command::new("git")
        .args(["config", "--file"])
        .arg(&config)
        .arg("init.templateDir")
        .arg(&template)
        .status()
        .unwrap();
    assert!(configured.success());
    for environment_template in [false, true] {
        // Isolate the environment in a child test process, never mutate global state
        // while the test harness runs other tests concurrently.
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "fixtures_ignore_user_git_templates",
                "--nocapture",
            ])
            .env("OPCORE_TEMPLATE_TEST_CHILD", "1")
            .env("GIT_CONFIG_GLOBAL", &config)
            .env_remove("GIT_TEMPLATE_DIR");
        if environment_template {
            command.env("GIT_TEMPLATE_DIR", &template);
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
