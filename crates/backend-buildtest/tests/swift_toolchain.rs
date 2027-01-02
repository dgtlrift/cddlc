//! Swift's toolchain (dgtlrift/cddlc#173): Swift 5.9 or later, with an
//! install command on every host. Few distributions package Swift, so most
//! Linux hosts get swiftly, swift.org's installer.

use backend_buildtest::toolchain::{install_commands, Host, Lang, Need};

#[test]
fn swift_is_a_language() {
    assert_eq!(Lang::from_name("swift"), Some(Lang::Swift));
    assert!(Lang::ALL.contains(&Lang::Swift));
}

#[test]
fn linux_hosts_get_swiftly_or_a_package() {
    let apt = install_commands(&[Need::Swift], Host::Apt).join("\n");
    assert!(apt.contains("swiftly init"), "{apt}");
    assert_eq!(
        install_commands(&[Need::Swift], Host::Dnf),
        ["sudo dnf install swiftlang"]
    );
    let brew = install_commands(&[Need::Swift], Host::Brew).join("\n");
    assert!(brew.contains("xcode-select --install"), "{brew}");
    let choco = install_commands(&[Need::Swift], Host::Choco).join("\n");
    assert!(
        choco.contains("winget install --id Swift.Toolchain"),
        "{choco}"
    );
}

#[test]
fn every_host_has_an_install() {
    for host in [
        Host::Apt,
        Host::Dnf,
        Host::Zypper,
        Host::Pacman,
        Host::Apk,
        Host::Brew,
        Host::Choco,
        Host::Unknown,
    ] {
        assert!(
            !install_commands(&[Need::Swift], host).is_empty(),
            "Swift on {host:?}"
        );
    }
}

#[test]
fn a_crashed_swift_build_is_told_from_a_failed_one() {
    use backend_buildtest::toolchain::toolchain_crashed;
    let report = "*** Signal 11: Backtracing from 0x7f1bf176e960... done ***\n\n\
                  *** Program crashed: Bad pointer dereference at 0x0000000000000006 ***";
    assert!(toolchain_crashed(None, report));
    // A compile error has an exit code, whatever it prints.
    assert!(!toolchain_crashed(Some(1), report));
    assert!(!toolchain_crashed(
        Some(1),
        "error: cannot find 'x' in scope"
    ));
    // Killed without Swift's crash report (a timeout's SIGKILL): not retried.
    assert!(!toolchain_crashed(None, ""));
}
