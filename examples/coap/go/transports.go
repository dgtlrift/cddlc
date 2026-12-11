package main

import (
	"crypto/tls"
	"crypto/x509"
	"fmt"
	"net/url"
	"os"
	"path/filepath"
	"strings"

	piondtls "github.com/pion/dtls/v3"
)

// Transport is one of the contract's transports, with its URI scheme.
type Transport struct {
	ID          string
	Scheme      string
	Secure      bool
	PortOffset  int
	Unsupported string // why this app can't do it, or ""
}

const noSCTP = "go-coap has no SCTP transport"

// Transports are the contract's, in its order. The secure ones authenticate
// both ends with X.509 certificates from one CA: the server requires the
// client's certificate, and the client checks the server's against the host
// in the URI.
var Transports = []Transport{
	{ID: "udp", Scheme: "coap"},
	{ID: "tcp", Scheme: "coap+tcp"},
	{ID: "sctp", Scheme: "coap+sctp", Unsupported: noSCTP},
	{ID: "dtls", Scheme: "coaps", Secure: true, PortOffset: 1},
	{ID: "tls", Scheme: "coaps+tcp", Secure: true, PortOffset: 1},
	{ID: "dtls-sctp", Scheme: "coaps+sctp", Secure: true, PortOffset: 1,
		Unsupported: noSCTP + ", so no DTLS over SCTP (RFC 6083)"},
	{ID: "dtls-group-sctp", Scheme: "coaps+sctp-group", Secure: true, PortOffset: 1,
		Unsupported: noSCTP + ", no SCTP multicast and no DTLS group keys"},
}

func transportByID(id string) (Transport, error) {
	for _, t := range Transports {
		if t.ID == strings.ToLower(id) {
			return t, nil
		}
	}
	return Transport{}, fmt.Errorf("unknown transport '%s' (udp, tcp, sctp, dtls, tls, dtls-sctp, dtls-group-sctp)", id)
}

func transportByScheme(u *url.URL) (Transport, error) {
	for _, t := range Transports {
		if t.Scheme == u.Scheme {
			return t, nil
		}
	}
	return Transport{}, fmt.Errorf("unknown URI scheme in %s (coap, coap+tcp, coap+sctp, coaps, coaps+tcp, coaps+sctp, coaps+sctp-group)", u)
}

// Pki is this node's key and certificate, and the CA it trusts: DIR/NAME.key,
// DIR/NAME.crt and DIR/ca.crt, as ../pki/make-pki.sh writes them.
type Pki struct {
	Cert tls.Certificate
	CAs  *x509.CertPool
}

// LoadPki returns nil when dir is "": only the clear-text transports work then.
func LoadPki(dir, name string) (*Pki, error) {
	if dir == "" {
		return nil, nil
	}
	cert, err := tls.LoadX509KeyPair(filepath.Join(dir, name+".crt"), filepath.Join(dir, name+".key"))
	if err != nil {
		return nil, fmt.Errorf("%s/%s.crt and .key (make them with pki/make-pki.sh): %w", dir, name, err)
	}
	ca, err := os.ReadFile(filepath.Join(dir, "ca.crt"))
	if err != nil {
		return nil, err
	}
	pool := x509.NewCertPool()
	if !pool.AppendCertsFromPEM(ca) {
		return nil, fmt.Errorf("%s/ca.crt has no certificate", dir)
	}
	return &Pki{Cert: cert, CAs: pool}, nil
}

// TLSServer requires the client's certificate. ALPN "coap": RFC 8323 §4.2.
func (p *Pki) TLSServer() *tls.Config {
	return &tls.Config{
		Certificates: []tls.Certificate{p.Cert},
		ClientCAs:    p.CAs,
		ClientAuth:   tls.RequireAndVerifyClientCert,
		NextProtos:   []string{"coap"},
	}
}

// TLSClient presents this node's certificate and checks the server's against host.
func (p *Pki) TLSClient(host string) *tls.Config {
	return &tls.Config{
		Certificates: []tls.Certificate{p.Cert},
		RootCAs:      p.CAs,
		ServerName:   host,
		NextProtos:   []string{"coap"},
	}
}

// DTLSServer requires the client's certificate.
func (p *Pki) DTLSServer() *piondtls.Config {
	return &piondtls.Config{
		Certificates: []tls.Certificate{p.Cert},
		ClientCAs:    p.CAs,
		ClientAuth:   piondtls.RequireAndVerifyClientCert,
	}
}

// DTLSClient presents this node's certificate and checks the server's against host.
func (p *Pki) DTLSClient(host string) *piondtls.Config {
	return &piondtls.Config{
		Certificates: []tls.Certificate{p.Cert},
		RootCAs:      p.CAs,
		ServerName:   host,
	}
}
