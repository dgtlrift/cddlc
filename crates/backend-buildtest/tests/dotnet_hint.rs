//! The .NET SDK's install commands: apt's package where the distribution has
//! it (Ubuntu 22.04 and later), and Microsoft's script, without root, where it
//! doesn't (Debian, older Ubuntu, other systems).

use backend_buildtest::toolchain::{install_commands, Host, Need};

#[test]
fn apt_has_the_package_and_the_script() {
    let lines = install_commands(&[Need::DotnetSdk8], Host::Apt).join("\n");
    assert!(lines.contains("sudo apt install dotnet-sdk-8.0"), "{lines}");
    assert!(
        lines.contains("https://dot.net/v1/dotnet-install.sh | bash -s -- --channel 8.0"),
        "{lines}"
    );
    assert!(lines.contains("DOTNET_ROOT=$HOME/.dotnet"), "{lines}");
}

#[test]
fn unknown_systems_get_the_script() {
    let lines = install_commands(&[Need::DotnetSdk8], Host::Unknown).join("\n");
    assert!(lines.contains("dotnet-install.sh"), "{lines}");
}
