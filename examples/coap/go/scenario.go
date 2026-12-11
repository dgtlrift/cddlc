package main

import (
	"bytes"
	"fmt"
	"strings"

	model "coap-device-cbor"

	"github.com/plgd-dev/go-coap/v3/message"
)

// Scenario runs the contract's steps (examples/coap/README.md) against one
// server. Each step prints one line: PASS <transport> <step>, or FAIL with why.
type Scenario struct {
	c      *Client
	label  string
	failed int
}

func (s *Scenario) Run() bool {
	s.step("discover", s.discover)
	s.step("put-config default", func() string { return s.putConfig("config-default") })
	s.step("put-config update", func() string { return s.putConfig("config-update") })
	s.step("put-config constraint", s.putInvalid)
	s.step("put-config content-format", s.putWrongFormat)
	s.step("post-readings", s.postReadings)
	s.step("observe", s.observe)
	return s.failed == 0
}

func (s *Scenario) step(name string, check func() string) {
	if why := check(); why == "" {
		fmt.Printf("PASS %s %s\n", s.label, name)
	} else {
		s.failed++
		fmt.Printf("FAIL %s %s: %s\n", s.label, name, why)
	}
}

func expect(what string, r Reply) string {
	s := fmt.Sprintf("expected %s, got %s", what, r.Code)
	if strings.HasPrefix(r.Code, "4.") && len(r.Payload) > 0 {
		s += " (" + r.Text() + ")"
	}
	return s
}

func (s *Scenario) discover() string {
	links, err := s.c.Discover()
	if err != nil {
		return err.Error()
	}
	for _, want := range []string{"/3303/0", "/config"} {
		found := false
		for _, l := range links {
			found = found || l == want
		}
		if !found {
			return fmt.Sprintf("expected %s in /.well-known/core, got %v", want, links)
		}
	}
	return ""
}

func (s *Scenario) configIs(want []byte) string {
	get, err := s.c.Get("/config", int(cbor))
	if err != nil {
		return err.Error()
	}
	if get.Code != "2.05" {
		return expect("2.05", get)
	}
	if get.Format != int(cbor) {
		return fmt.Sprintf("expected Content-Format 60, got %d", get.Format)
	}
	if !bytes.Equal(get.Payload, want) {
		return fmt.Sprintf("expected %x, got %x", want, get.Payload)
	}
	if _, err := model.DecodeDeviceConfig(get.Payload); err != nil {
		return err.Error()
	}
	return ""
}

// putConfig PUTs a fixture, then GETs: the same bytes.
func (s *Scenario) putConfig(name string) string {
	want := fixture(name)
	put, err := s.c.Put("/config", want, cbor)
	if err != nil {
		return err.Error()
	}
	if put.Code != "2.04" {
		return expect("2.04", put)
	}
	return s.configIs(want)
}

// putInvalid: interval 7200 breaks `.le 3600`: 4.00, and the configuration stays as it was.
func (s *Scenario) putInvalid() string {
	put, err := s.c.Put("/config", fixture("config-invalid"), cbor)
	if err != nil {
		return err.Error()
	}
	if put.Code != "4.00" {
		return expect("4.00", put)
	}
	return s.configIs(fixture("config-update"))
}

// putWrongFormat: CBOR sent as text/plain: 4.15.
func (s *Scenario) putWrongFormat() string {
	put, err := s.c.Put("/config", fixture("config-default"), message.TextPlain)
	if err != nil {
		return err.Error()
	}
	if put.Code != "4.15" {
		return expect("4.15", put)
	}
	return s.configIs(fixture("config-update"))
}

// postReadings POSTs the readings fixture, then GETs: the same pack, byte for byte.
func (s *Scenario) postReadings() string {
	want := fixture("readings")
	post, err := s.c.Post("/3303/0", want, senmlCBOR)
	if err != nil {
		return err.Error()
	}
	if post.Code != "2.04" {
		return expect("2.04", post)
	}
	get, err := s.c.Get("/3303/0", int(senmlCBOR))
	if err != nil {
		return err.Error()
	}
	if get.Code != "2.05" {
		return expect("2.05", get)
	}
	if get.Format != int(senmlCBOR) {
		return fmt.Sprintf("expected Content-Format 112, got %d", get.Format)
	}
	if !bytes.Equal(get.Payload, want) {
		return fmt.Sprintf("expected %x, got %x", want, get.Payload)
	}
	return ""
}

// observe: observe, then POST the readings fixture twice: three notifications
// (the registration's, then one per POST), each a pack that decodes, the last
// the fixture's bytes.
func (s *Scenario) observe() string {
	want := fixture("readings")
	got, err := s.c.Observe("/3303/0", 3, 15e9, func() { _, _ = s.c.Post("/3303/0", want, senmlCBOR) })
	if err != nil {
		return err.Error()
	}
	if len(got) < 3 {
		return fmt.Sprintf("expected 3 notifications, got %d", len(got))
	}
	for _, r := range got {
		if r.Code != "2.05" {
			return expect("2.05", r)
		}
		if _, err := model.DecodeSenmlPack(r.Payload); err != nil {
			return err.Error()
		}
	}
	if !bytes.Equal(got[2].Payload, want) {
		return fmt.Sprintf("expected the last notification %x, got %x", want, got[2].Payload)
	}
	return ""
}
