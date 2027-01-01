#!/usr/bin/env bash
# Builds the C# CoAP reference application: build/app/coap-device.dll, run
# through ./coap-device.
#
#   build/generated/   what cddlc generates from ../schema/coap-device.cddl
#                      (--lang csharp: a project with the types and their
#                      codecs, on System.Formats.Cbor)
#   build/app/         the app, built against it with Com.AugustCellars.CoAP
#                      (from NuGet)
#
# Needs the .NET 8 SDK (apt: dotnet-sdk-8.0; brew: dotnet@8).
#
#   ./build.sh       everything
#   ./build.sh app   without running cddlc: build/generated is already there
#                    (what ../run.sh does on a remote host, which has no cddlc)
#
#   CDDLC   the cddlc to run (default: cddlc on PATH)
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cddlc="${CDDLC:-cddlc}"
cd "$here"

if [[ "${1:-}" != app ]]; then
    rm -rf build/generated
    mkdir -p build/generated
    if ! "$cddlc" generate ../schema/coap-device.cddl --lang csharp --output build/generated >/dev/null 2>&1; then
        "$cddlc" generate ../schema/coap-device.cddl --lang csharp --output build/generated
        exit 1
    fi
fi

export DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1
dotnet build coap-device.csproj -c Release -o build/app -nologo -v quiet -clp:ErrorsOnly
