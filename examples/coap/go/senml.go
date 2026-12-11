package main

import (
	"embed"

	model "coap-device-cbor"
)

// The contract's fixtures, copied into fixtures/ by build.sh and built into
// the binary, so it runs from anywhere.
//
//go:embed fixtures/*.cbor
var fixtures embed.FS

// fixture is a fixture's bytes.
func fixture(name string) []byte {
	b, err := fixtures.ReadFile("fixtures/" + name + ".cbor")
	if err != nil {
		panic(err)
	}
	return b
}

func ptr[T any](v T) *T { return &v }

// temperature is a temperature record: {0: name, 6: time, 2: celsius}.
//
// cddlc turns senml-record's optional value choice into one struct per
// alternative: SenmlRecordAlt1 has no value, SenmlRecordAlt2 a numeric Value
// (label 2), Alt3 a StringValue (3), Alt4 a BoolValue (4), Alt5 a DataValue
// (8). NewSenmlRecordAlt2 says which. Members are named after the labels'
// rules in the schema: BaseName is bn (-2), Name is n (0). A `number` member
// is `any`: an int64, a uint64 or a float64.
func temperature(name string, celsius float64, time int64) model.SenmlRecord {
	return model.NewSenmlRecordAlt2(model.SenmlRecordAlt2{
		Name:  ptr(name),
		Time:  ptr[any](time),
		Value: celsius,
	})
}

// initialPack is what the server holds before anything is posted.
func initialPack() model.SenmlPack {
	return model.SenmlPack{model.NewSenmlRecordAlt2(model.SenmlRecordAlt2{
		BaseName: ptr("urn:dev:ow:10e2073a01080063:"),
		BaseUnit: ptr("Cel"),
		Name:     ptr("temp"),
		Time:     ptr[any](int64(0)),
		Value:    21.0,
	})}
}

// reading is the simulated sensor's nth reading.
func reading(n int64) model.SenmlPack {
	return model.SenmlPack{temperature("temp", 21.0+float64(n%8)*0.25, n)}
}

func defaultConfig() model.DeviceConfig {
	c, err := model.DecodeDeviceConfig(fixture("config-default"))
	if err != nil {
		panic(err)
	}
	return c
}
