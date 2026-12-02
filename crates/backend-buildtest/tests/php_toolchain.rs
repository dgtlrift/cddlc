//! PHP's toolchain (dgtlrift/cddlc#172): PHP 8.1 or later with mbstring and
//! the XML extensions PHPUnit uses, and Composer, with an install command on
//! every host.

use backend_buildtest::toolchain::{install_commands, Host, Lang, Need};

#[test]
fn php_is_a_language() {
    assert_eq!(Lang::from_name("php"), Some(Lang::Php));
    assert!(Lang::ALL.contains(&Lang::Php));
}

#[test]
fn apt_installs_php_its_extensions_and_composer() {
    assert_eq!(
        install_commands(&[Need::Php, Need::Composer], Host::Apt),
        ["sudo apt install php-cli php-mbstring php-xml composer"]
    );
    assert_eq!(
        install_commands(&[Need::Php, Need::Composer], Host::Brew),
        ["brew install php composer"]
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
        for need in [Need::Php, Need::Composer] {
            assert!(
                !install_commands(&[need], host).is_empty(),
                "{need:?} on {host:?}"
            );
        }
    }
}
