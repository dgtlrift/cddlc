package main

import (
	"bytes"
	"context"
	"fmt"
	"math"
	"os"
	"os/signal"
	"runtime"
	"slices"
	"strings"
	"sync"
	"syscall"
	"time"

	model "coap-device-cbor"

	"github.com/plgd-dev/go-coap/v3/message/pool"
)

// The contract's load test (../README.md, "Load test"), in phases. Each phase
// prints one LOAD <transport>/<phase> line, or a SKIP line when it doesn't
// apply:
//
//   - <t>: the request mix, confirmable (over TCP and TLS, which have no
//     message types, just the mix);
//   - non: the mix, non-confirmable (UDP, DTLS);
//   - observe: the mix, with every client also observing /3303/0, the mix's
//     POSTs making the notifications;
//   - block: a ~4 KB pack up (Block1) and down (Block2).
//
//   - dedup, multicast, oscore: in load_phases.go.
//
// A phase runs when its feature is asked for (--features): run.sh asks for
// those both this client and the server under test have.

// loadFeatures are the features a phase can be asked for, in order.
var loadFeatures = []string{"con", "non", "observe", "dedup", "block", "multicast", "oscore"}

// op is one kind of request: what it sends, and what a good answer is.
type op int

const (
	getConfig op = iota
	putConfig
	postReadings
	getReadings
	postLarge
	getLarge
)

func (o op) String() string {
	return [...]string{"GET_CONFIG", "PUT_CONFIG", "POST_READINGS", "GET_READINGS", "POST_LARGE", "GET_LARGE"}[o]
}

var (
	mixOps   = []op{getConfig, putConfig, postReadings, getReadings}
	blockOps = []op{postLarge, getLarge}
)

// tally is what one client saw.
type tally struct {
	mu                                       sync.Mutex
	requests, ok, errors, timeouts, notified int64
	reconnects                               int64
	latencies                                []time.Duration
	firstError                               string
}

func (t *tally) error(why string) {
	t.mu.Lock()
	defer t.mu.Unlock()
	t.errors++
	if t.firstError == "" {
		t.firstError = why
	}
}

// loadResult is a phase's LOAD or SKIP line, and whether it passes.
type loadResult struct {
	line string
	pass bool
}

type loadTest struct {
	uri      string
	pki      *Pki
	clients  int
	seconds  float64
	rate     float64
	timeout  time.Duration
	features map[string]bool
	config   []byte
	readings []byte
	large    []byte
	// multicast: GROUP:PORT and the interface (--mcast, --mcast-if), or "".
	mcast, mcastIf string
	// oscore: DIR/oscore.conf, or nil.
	osc *oscoreConf
	// emit prints a phase's line when it's done.
	emit func(loadResult)
}

func skipPhase(label, why string) loadResult {
	return loadResult{line: "SKIP " + label + ": " + why, pass: true}
}

// run runs every phase asked for against the server at the URI, over t.
func (l *loadTest) run(t Transport, maxErrorRate float64) []loadResult {
	datagram := t.ID == "udp" || t.ID == "dtls"
	dial := func(non bool) func(int) (*Client, error) {
		return func(int) (*Client, error) {
			c, err := Dial(l.uri, l.pki, l.timeout)
			if err == nil {
				c.non = non
			}
			return c, err
		}
	}
	// The mix, confirmable: the baseline every server gets.
	// Each phase's line goes out as soon as it's done (emit), so a phase
	// that hangs shows which one it was.
	add := func(out []loadResult, r loadResult) []loadResult {
		if l.emit != nil {
			l.emit(r)
		}
		return append(out, r)
	}
	out := add(nil, l.mix(t.ID, mixOps, dial(false), false, maxErrorRate))
	if l.features["non"] {
		if datagram {
			out = add(out, l.mix(t.ID+"/non", mixOps, dial(true), false, maxErrorRate))
		} else {
			out = add(out, skipPhase(t.ID+"/non", "TCP has no message types (RFC 8323)"))
		}
	}
	if l.features["observe"] {
		out = add(out, l.mix(t.ID+"/observe", mixOps, dial(false), true, maxErrorRate))
	}
	if l.features["block"] {
		// The large pack first, so a GET before any client's POST gets it.
		if c, err := Dial(l.uri, l.pki, l.timeout); err == nil {
			_, _ = c.Post("/3303/0", l.large, senmlCBOR)
			c.Close()
		}
		out = add(out, l.mix(t.ID+"/block", blockOps, dial(false), false, maxErrorRate))
	}
	if l.features["dedup"] {
		if t.ID == "udp" {
			out = add(out, l.dedup(t.ID+"/dedup"))
		} else {
			out = add(out, skipPhase(t.ID+"/dedup", "the load test sends duplicates over UDP only"))
		}
	}
	if l.features["multicast"] {
		switch {
		case t.ID != "udp":
			out = add(out, skipPhase(t.ID+"/multicast", "multicast is UDP only"))
		case l.mcast == "":
			out = add(out, skipPhase(t.ID+"/multicast", "no multicast group (--mcast GROUP:PORT --mcast-if IFACE)"))
		default:
			out = add(out, l.multicast(t.ID+"/multicast", maxErrorRate))
		}
	}
	if l.features["oscore"] {
		switch {
		case t.ID != "udp":
			out = add(out, skipPhase(t.ID+"/oscore", "the load test uses OSCORE over UDP only"))
		case l.osc == nil:
			out = add(out, skipPhase(t.ID+"/oscore", "no oscore.conf in --pki DIR (pki/make-pki.sh DIR oscore)"))
		case l.clients > l.osc.clients:
			out = add(out, skipPhase(t.ID+"/oscore", fmt.Sprintf("more clients than oscore.conf's %d", l.osc.clients)))
		default:
			out = add(out, l.oscorePhase(t.ID+"/oscore", maxErrorRate))
		}
	}
	return out
}

// setupTries is how many times a client tries its setup, each on a new
// session (dgtlrift/cddlc#526).
const setupTries = 3

// setup dials client i and makes its untimed first GET; observing, it
// registers too, and returns the deregistration.
func (l *loadTest) setup(dial func(int) (*Client, error), i int, t *tally, observe bool) (*Client, func(), error) {
	c, err := dial(i)
	if err != nil {
		return nil, nil, err
	}
	non := c.non
	c.non = false
	_, err = c.Get("/config", int(cbor))
	c.non = non
	if err != nil {
		c.Close()
		return nil, nil, err
	}
	if !observe {
		return c, nil, nil
	}
	obs, err := c.cc.Observe(context.Background(), "/3303/0", func(n *pool.Message) {
		notification(t, replyOf(n))
	})
	if err != nil {
		c.Close()
		return nil, nil, err
	}
	return c, func() {
		ctx, stop := c.ctx()
		defer stop()
		_ = obs.Cancel(ctx)
	}, nil
}

// mix runs the clients, each sending ops in turn: closed loop, or at --rate.
func (l *loadTest) mix(label string, ops []op, dial func(int) (*Client, error), observe bool, maxErrorRate float64) loadResult {
	tallies := make([]*tally, l.clients)
	var ready, done sync.WaitGroup
	start := make(chan struct{})
	var setupMu sync.Mutex
	setupError := ""
	var from, until time.Time
	for i := range l.clients {
		t := &tally{}
		tallies[i] = t
		ready.Add(1)
		done.Add(1)
		go func() {
			defer done.Done()
			fail := func(err error) {
				setupMu.Lock()
				if setupError == "" {
					setupError = err.Error()
				}
				setupMu.Unlock()
				ready.Done()
			}
			// Connect (and handshake) before the clock starts: a GET, untimed,
			// and confirmable whatever the phase, so a lost datagram is sent
			// again; and, observing, the registration. It's setup, not load: a
			// handshake that stalls on a busy machine gets another try, on a
			// new session, up to setupTries in all, each one logged
			// (dgtlrift/cddlc#526).
			var c *Client
			var cancel func()
			var err error
			for try := 1; try <= setupTries; try++ {
				if c, cancel, err = l.setup(dial, i, t, observe); err == nil {
					break
				}
				fmt.Fprintf(os.Stderr, "SETUP %s client %d, try %d of %d: %v\n", label, i, try, setupTries, err)
			}
			if err != nil {
				fail(err)
				return
			}
			defer func() { c.Close() }()
			ready.Done()
			<-start
			// A connection the server closes is dialled again, and counted:
			// one dropped session shouldn't fail every request after it. Not
			// while observing, since the observation lives on the connection.
			var redial func() (*Client, error)
			if !observe {
				redial = func() (*Client, error) { return dial(i) }
			}
			c = l.loop(c, redial, t, i, from, until, ops)
			if cancel != nil {
				// The last POSTs' notifications, then deregister.
				time.Sleep(300 * time.Millisecond)
				cancel()
				time.Sleep(100 * time.Millisecond)
			}
		}()
	}
	ready.Wait()
	from = time.Now()
	until = from.Add(time.Duration(l.seconds * float64(time.Second)))
	close(start)
	done.Wait()
	elapsed := math.Max(1e-9, until.Sub(from).Seconds())

	var requests, ok, errors, timeouts, notes, reconnects int64
	everyObserverNotified := true
	var all []time.Duration
	firstError := setupError
	for _, t := range tallies {
		t.mu.Lock()
		requests += t.requests
		ok += t.ok
		errors += t.errors
		timeouts += t.timeouts
		notes += t.notified
		reconnects += t.reconnects
		// The registration's response, and at least one change.
		everyObserverNotified = everyObserverNotified && (!observe || t.notified >= 2)
		all = append(all, t.latencies...)
		if firstError == "" {
			firstError = t.firstError
		}
		t.mu.Unlock()
	}
	slices.Sort(all)
	errorRate := 1.0
	if requests > 0 {
		errorRate = float64(errors+timeouts) / float64(requests)
	}
	pass := requests > 0 && setupError == "" && errorRate <= maxErrorRate && everyObserverNotified
	if observe && !everyObserverNotified && firstError == "" {
		firstError = "an observer got no notification"
	}
	var max time.Duration
	if len(all) > 0 {
		max = all[len(all)-1]
	}
	line := fmt.Sprintf("LOAD %s clients=%d seconds=%.1f requests=%d ok=%d errors=%d timeouts=%d rps=%.1f "+
		"p50_ms=%.2f p90_ms=%.2f p99_ms=%.2f max_ms=%.2f",
		label, l.clients, elapsed, requests, ok, errors, timeouts, float64(requests)/elapsed,
		pct(all, 0.50), pct(all, 0.90), pct(all, 0.99), ms(max))
	if observe {
		line += fmt.Sprintf(" notifications=%d nps=%.1f", notes, float64(notes)/elapsed)
	}
	if reconnects > 0 {
		line += fmt.Sprintf(" reconnects=%d", reconnects)
	}
	if firstError != "" {
		line += ` first_error="` + strings.ReplaceAll(firstError, `"`, "'") + `"`
	}
	return loadResult{line: line, pass: pass}
}

// notification must be a 2.05 with a pack that decodes.
func notification(t *tally, r Reply) {
	t.mu.Lock()
	t.notified++
	t.mu.Unlock()
	if r.Code != "2.05" {
		t.error("notification: expected 2.05, got " + r.Code)
	} else if _, err := model.DecodeSenmlPack(r.Payload); err != nil {
		t.error("notification: " + err.Error())
	}
}

func ms(d time.Duration) float64 { return float64(d) / 1e6 }

func pct(sorted []time.Duration, p float64) float64 {
	if len(sorted) == 0 {
		return 0
	}
	i := int(math.Ceil(p*float64(len(sorted)))) - 1
	return ms(sorted[max(0, min(len(sorted)-1, i))])
}

// loop sends ops until the phase ends, and returns the client it ended with.
func (l *loadTest) loop(c *Client, redial func() (*Client, error), t *tally, index int, from, until time.Time, ops []op) *Client {
	// With a rate, client i sends at start + (i + k * clients) * interval.
	var interval time.Duration
	if l.rate > 0 {
		interval = time.Duration(1e9 * float64(l.clients) / l.rate)
	}
	next := from.Add(interval * time.Duration(index) / time.Duration(l.clients))
	o := index % len(ops)
	var lastRedial time.Time
	for {
		now := time.Now()
		if !now.Before(until) {
			return c
		}
		if interval > 0 && now.Before(next) {
			time.Sleep(next.Sub(now))
			continue
		}
		next = next.Add(interval)
		which := ops[o]
		o = (o + 1) % len(ops)
		t0 := time.Now()
		r, err := l.send(c, which)
		latency := time.Since(t0)
		t.mu.Lock()
		t.requests++
		t.mu.Unlock()
		if err != nil {
			t.error(which.String() + ": " + err.Error())
			if redial != nil && c.closed() {
				// At most one redial a quarter-second: a server that's gone
				// shouldn't be hammered with handshakes.
				time.Sleep(time.Until(lastRedial.Add(250 * time.Millisecond)))
				lastRedial = time.Now()
				if fresh, err := redial(); err == nil {
					c.Close()
					c = fresh
					t.mu.Lock()
					t.reconnects++
					t.mu.Unlock()
				}
			}
			continue
		}
		if r.Code == "timeout" {
			t.mu.Lock()
			t.timeouts++
			t.mu.Unlock()
			continue
		}
		if why := l.check(which, r); why != "" {
			t.error(which.String() + ": " + why)
			continue
		}
		t.mu.Lock()
		t.ok++
		t.latencies = append(t.latencies, latency)
		t.mu.Unlock()
	}
}

func (l *loadTest) send(c *Client, o op) (Reply, error) {
	switch o {
	case getConfig:
		return c.Get("/config", int(cbor))
	case putConfig:
		return c.Put("/config", l.config, cbor)
	case postReadings:
		return c.Post("/3303/0", l.readings, senmlCBOR)
	case postLarge:
		return c.Post("/3303/0", l.large, senmlCBOR)
	default: // getReadings, getLarge
		return c.Get("/3303/0", int(senmlCBOR))
	}
}

// check is "" when the response is what the contract says, or why not.
func (l *loadTest) check(o op, r Reply) string {
	want := "2.05"
	if o == putConfig || o == postReadings || o == postLarge {
		want = "2.04"
	}
	if r.Code != want {
		return "expected " + want + ", got " + r.Code + " " + r.Text()
	}
	var err error
	switch o {
	case getConfig:
		_, err = model.DecodeDeviceConfig(r.Payload)
	case getReadings:
		_, err = model.DecodeSenmlPack(r.Payload)
	case getLarge:
		// Every client posts the same large pack, so that's what comes back.
		if !bytes.Equal(r.Payload, l.large) {
			return fmt.Sprintf("expected the large pack (%d bytes), got %d bytes", len(l.large), len(r.Payload))
		}
	}
	if err != nil {
		return err.Error()
	}
	return ""
}

// load is the load command: every phase asked for, one line each; exit 0
// when every phase passes.
func load(a *args) int {
	if a.uri == "" {
		return fail("load needs --uri")
	}
	u, err := parseURL(a.uri)
	if err != nil {
		return fail("--uri: " + err.Error())
	}
	t, err := transportByScheme(u)
	if err != nil {
		return fail(err.Error())
	}
	if why := skipReason(t, a.pki); why != "" {
		fmt.Printf("SKIP %s: %s\n", t.ID, why)
		return 0
	}
	features := map[string]bool{}
	for _, f := range strings.Split(a.features, ",") {
		if f = strings.TrimSpace(f); f == "" {
			continue
		}
		if !slices.Contains(loadFeatures, f) {
			return fail(fmt.Sprintf("unknown feature '%s' %v", f, loadFeatures))
		}
		features[f] = true
	}
	l := &loadTest{uri: a.uri, pki: a.pki, clients: a.clients, seconds: a.seconds, rate: a.rate,
		timeout: a.timeout, features: features,
		config: fixture("config-update"), readings: fixture("readings"), large: fixture("readings-large"),
		mcast: a.mcast, mcastIf: a.mcastIf}
	if l.osc, err = readOscoreConf(a.pkiDir); err != nil {
		return fail("oscore.conf: " + err.Error())
	}
	ok := true
	l.emit = func(r loadResult) {
		line := r.line
		if strings.HasPrefix(line, "LOAD ") {
			line += map[bool]string{true: " result=PASS", false: " result=FAIL"}[r.pass]
		}
		fmt.Println(line)
		_ = os.Stdout.Sync()
		ok = ok && r.pass
	}
	// A run that hangs is stopped (run.sh's timeout sends SIGTERM): say where
	// every goroutine was, so the log shows what it was waiting on.
	stacks := make(chan os.Signal, 1)
	signal.Notify(stacks, syscall.SIGTERM)
	go func() {
		<-stacks
		buf := make([]byte, 1<<20)
		n := runtime.Stack(buf, true)
		fmt.Fprintf(os.Stderr, "load: stopped (SIGTERM); goroutines:\n%s\n", buf[:n])
		os.Exit(1)
	}()
	l.run(t, a.maxErrors/100)
	if ok {
		return 0
	}
	return 1
}
