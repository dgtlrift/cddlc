// The Go CoAP reference application: go-coap, with the types and CBOR codec
// cddlc generates from ../schema/coap-device.cddl. See README.md, and the
// contract in ../README.md.
package main

import (
	"fmt"
	"io"
	"net"
	"os"
	"os/signal"
	"strconv"
	"strings"
	"syscall"
	"time"

	model "coap-device-cbor"

	"github.com/plgd-dev/go-coap/v3/message"
)

const usage = `usage:
  coap-device server     [--host H] [--port P] [--transports LIST] [--pki DIR] [--node NAME] [--tick-ms N] [--detach]
                         [--mcast GROUP:PORT --mcast-if IFACE]
  coap-device client     --uri URI [--pki DIR] [--node NAME] COMMAND
      get-readings | post-readings | get-config | put-config [FIXTURE] | observe [--count N] | discover
  coap-device scenario   --uri URI [--pki DIR] [--node NAME]
  coap-device loopback   [--transports LIST] [--pki DIR] [--node NAME]
  coap-device load       --uri URI [--pki DIR] [--node NAME] [--clients N] [--seconds S] [--rate R] [--max-errors PCT]
                         [--features LIST] [--timeout-ms N]
  coap-device transports
  coap-device capabilities

LIST is a comma-separated list of udp, tcp, sctp, dtls, tls, dtls-sctp, dtls-group-sctp
(default: all). URI schemes: coap (UDP), coap+tcp, coap+sctp, coaps (DTLS),
coaps+tcp (TLS), coaps+sctp, coaps+sctp-group.
--pki DIR holds DIR/NAME.key, DIR/NAME.crt and DIR/ca.crt (pki/make-pki.sh);
NAME defaults to localhost. --port P: coap on P, coaps on P+1 (default 5683;
0 picks free ports).
`

const capabilities = `server con yes
server non yes
server observe yes
server dedup yes
server block yes
server multicast yes
server oscore yes
client con yes
client non yes
client observe yes
client dedup no the Go load test doesn't send duplicates yet
client block yes
client multicast no the Go load test doesn't do multicast yet
client oscore no the Go load test doesn't do OSCORE yet
`

// args are the options every command takes, before or after the command.
type args struct {
	command    string
	host       string
	port       int
	transports string
	pkiDir     string
	node       string
	uri        string
	count      int
	tick       time.Duration
	timeout    time.Duration
	detach     bool
	mcast      string
	mcastIf    string
	rest       []string
	pki        *Pki
	// The load test's.
	clients   int
	seconds   float64
	rate      float64
	maxErrors float64
	features  string
}

func parse(argv []string) (*args, error) {
	a := &args{host: "127.0.0.1", port: 5683, node: "localhost", count: 3,
		timeout: 10 * time.Second, clients: 8, seconds: 10, maxErrors: 0.1,
		features: strings.Join(loadFeatures, ",")}
	ids := make([]string, len(Transports))
	for i, t := range Transports {
		ids[i] = t.ID
	}
	a.transports = strings.Join(ids, ",")
	next := func(i *int) (string, error) {
		*i++
		if *i >= len(argv) {
			return "", fmt.Errorf("%s needs a value", argv[*i-1])
		}
		return argv[*i], nil
	}
	fnum := func(i *int) (float64, error) {
		s, err := next(i)
		if err != nil {
			return 0, err
		}
		return strconv.ParseFloat(s, 64)
	}
	num := func(i *int) (int, error) {
		s, err := next(i)
		if err != nil {
			return 0, err
		}
		return strconv.Atoi(s)
	}
	for i := 0; i < len(argv); i++ {
		var err error
		var n int
		switch argv[i] {
		case "--host":
			a.host, err = next(&i)
		case "--port":
			a.port, err = num(&i)
		case "--transports":
			a.transports, err = next(&i)
		case "--pki":
			a.pkiDir, err = next(&i)
		case "--node":
			a.node, err = next(&i)
		case "--uri":
			a.uri, err = next(&i)
		case "--count":
			a.count, err = num(&i)
		case "--tick-ms":
			n, err = num(&i)
			a.tick = time.Duration(n) * time.Millisecond
		case "--timeout-ms":
			n, err = num(&i)
			a.timeout = time.Duration(n) * time.Millisecond
		case "--mcast":
			a.mcast, err = next(&i)
		case "--mcast-if":
			a.mcastIf, err = next(&i)
		case "--detach":
			a.detach = true
		case "--clients":
			a.clients, err = num(&i)
		case "--seconds":
			a.seconds, err = fnum(&i)
		case "--rate":
			a.rate, err = fnum(&i)
		case "--max-errors":
			a.maxErrors, err = fnum(&i)
		case "--features":
			a.features, err = next(&i)
		default:
			if a.command == "" {
				a.command = argv[i]
			} else {
				a.rest = append(a.rest, argv[i])
			}
		}
		if err != nil {
			return nil, err
		}
	}
	var err error
	a.pki, err = LoadPki(a.pkiDir, a.node)
	return a, err
}

func (a *args) transportList() ([]Transport, error) {
	var out []Transport
	for _, id := range strings.Split(a.transports, ",") {
		if id = strings.TrimSpace(id); id == "" {
			continue
		}
		t, err := transportByID(id)
		if err != nil {
			return nil, err
		}
		out = append(out, t)
	}
	return out, nil
}

func skipReason(t Transport, pki *Pki) string {
	if t.Unsupported != "" {
		return t.Unsupported
	}
	if t.Secure && pki == nil {
		return "no certificates (--pki DIR)"
	}
	return ""
}

func fail(why string) int {
	if why != "" {
		fmt.Fprintln(os.Stderr, "coap-device: "+why)
	}
	fmt.Fprint(os.Stderr, usage)
	return 2
}

func main() { os.Exit(run(os.Args[1:])) }

func run(argv []string) int {
	if len(argv) == 0 {
		return fail("")
	}
	a, err := parse(argv)
	if err != nil {
		return fail(err.Error())
	}
	switch a.command {
	case "capabilities":
		// What this app does beyond the scenario, as a server and as a
		// load-test client: "<role> <feature> yes" or "<role> <feature> no
		// <why>". run.sh runs a load-test phase when both sides have it.
		fmt.Print(capabilities)
		return 0
	case "transports":
		for _, t := range Transports {
			if t.Unsupported == "" {
				fmt.Println(t.ID + " yes")
			} else {
				fmt.Println(t.ID + " no " + t.Unsupported)
			}
		}
		return 0
	case "server":
		return server(a)
	case "client":
		return client(a)
	case "scenario":
		return scenario(a)
	case "loopback":
		return loopback(a)
	case "load":
		return load(a)
	case "":
		return fail("no command")
	}
	return fail("unknown command '" + a.command + "'")
}

// server prints LISTEN <uri> for each transport, then READY, and serves
// until stdin closes or the process is stopped.
func server(a *args) int {
	ts, err := a.transportList()
	if err != nil {
		return fail(err.Error())
	}
	var serve []Transport
	for _, t := range ts {
		if why := skipReason(t, a.pki); why != "" {
			fmt.Printf("SKIP %s: %s\n", t.ID, why)
		} else {
			serve = append(serve, t)
		}
	}
	proc, err := LoadOscore(a.pkiDir)
	if err != nil {
		return fail(err.Error())
	}
	var mc *Multicast
	if a.mcast != "" {
		group, err := net.ResolveUDPAddr("udp4", a.mcast)
		if err != nil {
			return fail("--mcast GROUP:PORT: " + err.Error())
		}
		iface, err := net.InterfaceByName(a.mcastIf)
		if err != nil {
			return fail("--mcast-if: " + err.Error())
		}
		mc = &Multicast{Group: group, Iface: iface}
	}
	s, err := StartServer(a.host, a.port, serve, a.pki, a.tick, proc, mc)
	if err != nil {
		fmt.Fprintln(os.Stderr, "coap-device:", err)
		return 1
	}
	defer s.Close()
	for _, u := range s.URIs {
		fmt.Println("LISTEN " + u)
	}
	fmt.Println("READY")
	stop := make(chan struct{}, 2)
	sig := make(chan os.Signal, 1)
	signal.Notify(sig, syscall.SIGTERM, os.Interrupt)
	go func() { <-sig; stop <- struct{}{} }()
	if !a.detach {
		go func() { _, _ = io.Copy(io.Discard, os.Stdin); stop <- struct{}{} }()
	}
	<-stop
	return 0
}

// show prints a response's code, then its payload decoded with the generated types.
func show(r Reply) {
	fmt.Println(r.Code)
	if len(r.Payload) == 0 {
		return
	}
	var v any
	var err error
	switch r.Format {
	case int(senmlCBOR):
		v, err = model.DecodeSenmlPack(r.Payload)
	case int(cbor):
		v, err = model.DecodeDeviceConfig(r.Payload)
	default:
		fmt.Println(r.Text())
		return
	}
	if err != nil {
		fmt.Printf("%x (%v)\n", r.Payload, err)
		return
	}
	fmt.Printf("%+v\n", v)
}

func client(a *args) int {
	if a.uri == "" || len(a.rest) == 0 {
		return fail("client needs --uri and a command")
	}
	c, err := Dial(a.uri, a.pki, a.timeout)
	if err != nil {
		fmt.Fprintln(os.Stderr, "coap-device:", err)
		return 1
	}
	defer c.Close()
	var r Reply
	switch a.rest[0] {
	case "discover":
		links, err := c.Discover()
		if err != nil {
			fmt.Fprintln(os.Stderr, "coap-device:", err)
			return 1
		}
		for _, l := range links {
			fmt.Println(l)
		}
		return 0
	case "observe":
		got, err := c.Observe("/3303/0", a.count, a.timeout*time.Duration(a.count), nil)
		if err != nil {
			fmt.Fprintln(os.Stderr, "coap-device:", err)
			return 1
		}
		for _, n := range got {
			show(n)
		}
		return 0
	case "get-readings":
		r, err = c.Get("/3303/0", int(senmlCBOR))
	case "get-config":
		r, err = c.Get("/config", int(cbor))
	case "post-readings":
		r, err = c.Post("/3303/0", fixture("readings"), senmlCBOR)
	case "put-config":
		name := "config-update"
		if len(a.rest) > 1 {
			name = a.rest[1]
		}
		r, err = c.Put("/config", fixture(name), message.MediaType(cbor))
	default:
		return fail("unknown client command '" + a.rest[0] + "'")
	}
	if err != nil {
		fmt.Fprintln(os.Stderr, "coap-device:", err)
		return 1
	}
	show(r)
	if strings.HasPrefix(r.Code, "2.") {
		return 0
	}
	return 1
}

func scenario(a *args) int {
	if a.uri == "" {
		return fail("scenario needs --uri")
	}
	c, t, code := dialFor(a, a.uri)
	if c == nil {
		return code
	}
	defer c.Close()
	if (&Scenario{c: c, label: t.ID}).Run() {
		return 0
	}
	return 1
}

// dialFor connects to uri, or prints the SKIP line or the error: a nil Client
// with the exit code then.
func dialFor(a *args, uri string) (*Client, Transport, int) {
	u, err := parseURL(uri)
	if err != nil {
		return nil, Transport{}, fail(err.Error())
	}
	t, err := transportByScheme(u)
	if err != nil {
		return nil, t, fail(err.Error())
	}
	if why := skipReason(t, a.pki); why != "" {
		fmt.Printf("SKIP %s: %s\n", t.ID, why)
		return nil, t, 0
	}
	c, err := Dial(uri, a.pki, a.timeout)
	if err != nil {
		// The connection itself failed (a refused handshake, say): every step fails.
		fmt.Printf("FAIL %s discover: %v\n", t.ID, err)
		return nil, t, 1
	}
	return c, t, 0
}

// loopback runs its own server, on free ports, and its own client, over each transport.
func loopback(a *args) int {
	ts, err := a.transportList()
	if err != nil {
		return fail(err.Error())
	}
	ok := true
	for _, t := range ts {
		if why := skipReason(t, a.pki); why != "" {
			fmt.Printf("SKIP %s: %s\n", t.ID, why)
			continue
		}
		s, err := StartServer("127.0.0.1", 0, []Transport{t}, a.pki, a.tick, nil, nil)
		if err != nil {
			fmt.Printf("FAIL %s discover: %v\n", t.ID, err)
			ok = false
			continue
		}
		c, _, code := dialFor(a, s.URIs[0])
		if c != nil {
			ok = (&Scenario{c: c, label: t.ID}).Run() && ok
			c.Close()
		} else if code != 0 {
			ok = false
		}
		s.Close()
	}
	if ok {
		return 0
	}
	return 1
}
