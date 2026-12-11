module example.com/coap-device

go 1.26.0

require (
	coap-device-cbor v0.0.0
	github.com/pion/dtls/v3 v3.1.16
	github.com/plgd-dev/go-coap/v3 v3.9.2
)

require (
	github.com/dsnet/golib/memfile v1.0.0 // indirect
	github.com/fxamacker/cbor/v2 v2.9.0 // indirect
	github.com/pion/logging v0.2.4 // indirect
	github.com/pion/transport/v5 v5.1.6 // indirect
	github.com/x448/float16 v0.8.4 // indirect
	golang.org/x/crypto v0.59.0 // indirect
	golang.org/x/exp v0.0.0-20261201173642-769317750722 // indirect
	golang.org/x/net v0.63.0 // indirect
	golang.org/x/sync v0.25.0 // indirect
	golang.org/x/sys v0.50.0 // indirect
)

// The types and codec cddlc generates from ../schema/coap-device.cddl
// (build.sh writes them there).
replace coap-device-cbor => ./build/generated/coap-device-cbor
