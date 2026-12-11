use std::process::Command;

fn kiln(arg: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_kiln"))
        .arg(arg)
        .output()
        .expect("run kiln")
}

#[test]
fn version_prints_package_version() {
    let out = kiln("--version");
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("kiln {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn unknown_command_fails() {
    assert_eq!(kiln("bogus").status.code(), Some(2));
}
