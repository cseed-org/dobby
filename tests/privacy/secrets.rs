//! Secrets and settings never show up in what the program prints or logs.

use dobby_testkit::DobbyProcess;
use std::process::Output;

const VALUE: &str = "synthetic-value-that-must-not-appear";

fn assert_hidden(output: &Output) {
    for text in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(text);
        assert!(!text.contains(VALUE), "{text}");
    }
}

#[test]
fn no_command_prints_a_secret_even_at_the_most_detailed_log_level() {
    let settings = format!("[model]\nbase_url = 'https://{VALUE}.example'\nname = '{VALUE}'");
    let mut dobby = DobbyProcess::new(env!("CARGO_BIN_EXE_dobby"), &settings);
    let names = [
        "DISCORD_TOKEN_FILE",
        "MODEL_API_KEY_FILE",
        "DASHBOARD_TOKEN_FILE",
        "DASHBOARD_ACCESS_CLIENT_ID_FILE",
        "DASHBOARD_ACCESS_CLIENT_SECRET_FILE",
        "COMPOSIO_API_KEY_FILE",
        "LUMA_API_KEY_FILE",
    ];
    for name in names {
        dobby.secret(name, VALUE);
    }
    dobby.start();
    let doctor = dobby.command(&["doctor"]);
    assert_hidden(&doctor);
    let report = String::from_utf8_lossy(&doctor.stdout).into_owned();
    for name in names {
        let line = report.lines().find(|line| line.contains(name)).unwrap();
        assert!(line.starts_with("set "), "{line}");
    }
    for command in [&["backup"][..], &["setup"], &["health", "ready"]] {
        assert_hidden(&dobby.command(command));
    }
    assert!(dobby.stop().success());
    assert!(!dobby.log().contains(VALUE), "{}", dobby.log());
}

#[test]
fn a_secret_pasted_into_the_settings_is_not_echoed() {
    for settings in [
        format!("[model]\nkey = '{VALUE}'"),
        format!("[discord]\nguild_id = '{VALUE}'"),
        format!("[model\n{VALUE}"),
    ] {
        let output = DobbyProcess::new(env!("CARGO_BIN_EXE_dobby"), &settings).command(&["doctor"]);
        assert!(!output.status.success());
        assert_hidden(&output);
    }
}
