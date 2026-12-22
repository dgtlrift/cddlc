package main

import (
	"bytes"
	"crypto/rand"
	"fmt"
	"math"
	"net"
	"strings"
	"sync"
	"time"

	model "coap-device-cbor"

	"github.com/plgd-dev/go-coap/v3/message"
	"github.com/plgd-dev/go-coap/v3/message/codes"
	"github.com/plgd-dev/go-coap/v3/udp/coder"
	"golang.org/x/net/ipv4"
)

// The load test's phases beyond the mix (load.go): dedup, multicast and
// oscore, as the Java app's (../java/src/main/java/example/coap/LoadTest.java).

// encode is one CoAP message as a datagram (RFC 7252 §3).
func encode(m message.Message) ([]byte, error) {
	buf := make([]byte, 2048)
	n, err := coder.DefaultCoder.Encode(m, buf)
	if err != nil {
		return nil, err
	}
	return buf[:n], nil
}

// decodeBuf is a message to decode into: go-coap's decoder fills a
// preallocated options slice ("too small options buffer" without one).
func decodeBuf() message.Message {
	return message.Message{Options: make(message.Options, 0, 16)}
}

func randomToken(n int) message.Token {
	t := make([]byte, n)
	_, _ = rand.Read(t)
	return t
}

// uriPath is path's Uri-Path options.
func uriPath(path string) message.Options {
	var opts message.Options
	for _, seg := range strings.Split(strings.Trim(path, "/"), "/") {
		opts = append(opts, message.Option{ID: message.URIPath, Value: []byte(seg)})
	}
	return opts
}

// posts is /stats's count of POSTs processed.
func (l *loadTest) posts() (uint64, error) {
	c, err := Dial(l.uri, l.pki, l.timeout)
	if err != nil {
		return 0, err
	}
	defer c.Close()
	r, err := c.Get("/stats", int(cbor))
	if err != nil {
		return 0, err
	}
	if r.Code != "2.05" {
		return 0, fmt.Errorf("GET /stats: %s", r.Code)
	}
	s, err := model.DecodeDeviceStats(r.Payload)
	if err != nil {
		return 0, fmt.Errorf("GET /stats: %w", err)
	}
	return s.Posts, nil
}

// dedup sends confirmable POSTs, each datagram twice, as a network that
// duplicates would. The server must process each once (RFC 7252 §4.5) and
// answer both copies (or the first, if the copy came while it was busy).
func (l *loadTest) dedup(label string) loadResult {
	pairs := int(math.Max(20, math.Min(500, l.seconds*20)))
	u, err := parseURL(l.uri)
	if err != nil {
		return loadResult{line: fmt.Sprintf(`LOAD %s first_error="%s"`, label, quote(err.Error()))}
	}
	before, err := l.posts()
	if err != nil {
		return loadResult{line: fmt.Sprintf(`LOAD %s first_error="%s"`, label, quote(err.Error()))}
	}
	conn, err := dedupConn(u.Host)
	if err != nil {
		return loadResult{line: fmt.Sprintf(`LOAD %s first_error="%s"`, label, quote(err.Error()))}
	}
	defer conn.Close()
	wait := min(l.timeout, 2*time.Second)
	var answered, both, identical int
	firstError := ""
	var mid [2]byte
	_, _ = rand.Read(mid[:])
	id := int(mid[0])<<8 | int(mid[1])
	t0 := time.Now()
	for range pairs {
		id = (id + 1) & 0xffff
		opts := uriPath("/3303/0")
		opts = append(opts, message.Option{ID: message.ContentFormat, Value: []byte{byte(senmlCBOR)}})
		dgram, err := encode(message.Message{
			Token: randomToken(4), Options: opts, Code: codes.POST, Payload: l.readings,
			MessageID: int32(id), Type: message.Confirmable,
		})
		if err != nil {
			return loadResult{line: fmt.Sprintf(`LOAD %s first_error="%s"`, label, quote(err.Error()))}
		}
		_, _ = conn.Write(dgram)
		_, _ = conn.Write(dgram)
		var got [][]byte
		deadline := time.Now().Add(wait)
		buf := make([]byte, 2048)
		for len(got) < 2 {
			_ = conn.SetReadDeadline(deadline)
			n, err := conn.Read(buf)
			if err != nil {
				break
			}
			// A server may answer the copy too (with the same ACK) or not,
			// if it came while the first was being processed: either is
			// right (RFC 7252 §4.5), so don't wait long for it.
			deadline = time.Now().Add(100 * time.Millisecond)
			m := decodeBuf()
			if _, err := coder.DefaultCoder.Decode(buf[:n], &m); err != nil || int(m.MessageID) != id {
				continue
			}
			if m.Code != codes.Changed {
				if firstError == "" {
					firstError = "expected 2.04, got " + dotted(m.Code)
				}
				continue
			}
			got = append(got, bytes.Clone(buf[:n]))
		}
		if len(got) > 0 {
			answered++
		}
		if len(got) == 2 {
			both++
			if bytes.Equal(got[0], got[1]) {
				identical++
			}
		}
	}
	elapsed := time.Since(t0).Seconds()
	after, err := l.posts()
	if err != nil && firstError == "" {
		firstError = err.Error()
	}
	processed := int(after - before)
	errors := abs(processed-pairs) + (pairs - answered)
	if processed != pairs && firstError == "" {
		firstError = fmt.Sprintf("the server processed %d POSTs for %d (each sent twice)", processed, pairs)
	}
	line := fmt.Sprintf("LOAD %s duplicates=%d processed=%d answered=%d answered_twice=%d identical=%d errors=%d seconds=%.1f",
		label, pairs, processed, answered, both, identical, errors, elapsed)
	if firstError != "" {
		line += ` first_error="` + quote(firstError) + `"`
	}
	return loadResult{line: line, pass: errors == 0 && err == nil}
}

// dedupConn is the dedup phase's socket, on a random port from 20000 to
// 32767: outside the ephemeral ports (Linux 32768 to 60999, macOS from
// 49152), so no earlier client of this run can have just used it. A server
// keeps each exchange by address and Message ID for EXCHANGE_LIFETIME
// (247 s); a reused port whose Message IDs it has seen gets the old answers,
// and the POSTs aren't processed.
func dedupConn(host string) (net.Conn, error) {
	to, err := net.ResolveUDPAddr("udp", host)
	if err != nil {
		return nil, err
	}
	for range 50 {
		var b [2]byte
		_, _ = rand.Read(b[:])
		local := &net.UDPAddr{Port: 20000 + (int(b[0])<<8|int(b[1]))%12768}
		conn, err := net.DialUDP("udp", local, to)
		if err == nil {
			return conn, nil
		}
		if !strings.Contains(err.Error(), "address already in use") {
			return nil, err
		}
	}
	return nil, fmt.Errorf("no free port from 20000 to 32767")
}

func abs(n int) int {
	if n < 0 {
		return -n
	}
	return n
}

func quote(s string) string { return strings.ReplaceAll(s, `"`, "'") }

// multicast sends non-confirmable GET /config to the group, 50 a second (a
// modest pace, whatever --rate says: multicast reaches every host on the
// link), then waits out the servers' leisure. Each must be answered by a
// response that decodes.
func (l *loadTest) multicast(label string, maxErrorRate float64) loadResult {
	const pace = 50.0
	fail := func(err error) loadResult {
		return loadResult{line: fmt.Sprintf(`LOAD %s group=%s first_error="%s"`, label, l.mcast, quote(err.Error()))}
	}
	group, err := net.ResolveUDPAddr("udp4", l.mcast)
	if err != nil {
		return fail(err)
	}
	conn, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4zero})
	if err != nil {
		return fail(err)
	}
	defer conn.Close()
	pc := ipv4.NewPacketConn(conn)
	if l.mcastIf != "" {
		ifi, err := net.InterfaceByName(l.mcastIf)
		if err != nil {
			return fail(err)
		}
		if err := pc.SetMulticastInterface(ifi); err != nil {
			return fail(err)
		}
	}
	_ = pc.SetMulticastTTL(1)

	var mu sync.Mutex
	answers := map[string]int{}
	var responses, errors int
	firstError := ""
	done := make(chan struct{})
	go func() {
		defer close(done)
		buf := make([]byte, 2048)
		for {
			n, _, err := conn.ReadFromUDP(buf)
			if err != nil {
				return
			}
			m := decodeBuf()
			if _, err := coder.DefaultCoder.Decode(buf[:n], &m); err != nil {
				continue
			}
			mu.Lock()
			count, ok := answers[string(m.Token)]
			if ok && m.Code >= codes.Created {
				responses++
				answers[string(m.Token)] = count + 1
				why := ""
				if m.Code != codes.Content {
					why = "expected 2.05, got " + dotted(m.Code)
				} else if _, err := model.DecodeDeviceConfig(m.Payload); err != nil {
					why = err.Error()
				}
				if why != "" {
					errors++
					if firstError == "" {
						firstError = why
					}
				}
			}
			mu.Unlock()
		}
	}()

	var mid [2]byte
	_, _ = rand.Read(mid[:])
	id := int(mid[0])<<8 | int(mid[1])
	requests := 0
	end := time.Now().Add(time.Duration(l.seconds * float64(time.Second)))
	next := time.Now()
	for time.Now().Before(end) {
		id = (id + 1) & 0xffff
		tok := randomToken(6)
		opts := uriPath("/config")
		opts = append(opts, message.Option{ID: message.Accept, Value: []byte{byte(cbor)}})
		dgram, err := encode(message.Message{Token: tok, Options: opts, Code: codes.GET,
			MessageID: int32(id), Type: message.NonConfirmable})
		if err != nil {
			return fail(err)
		}
		mu.Lock()
		answers[string(tok)] = 0
		mu.Unlock()
		if _, err := conn.WriteToUDP(dgram, group); err != nil {
			return fail(err)
		}
		requests++
		next = next.Add(time.Duration(float64(time.Second) / pace))
		time.Sleep(time.Until(next))
	}
	// A server waits a random leisure, up to 5 s by default, before it
	// answers a multicast request (RFC 7252 §8.2).
	time.Sleep(5500 * time.Millisecond)
	_ = conn.Close()
	<-done

	mu.Lock()
	defer mu.Unlock()
	answered := 0
	for _, n := range answers {
		if n > 0 {
			answered++
		}
	}
	missing := 1.0
	if requests > 0 {
		missing = 1 - float64(answered)/float64(requests)
	}
	line := fmt.Sprintf("LOAD %s group=%s requests=%d answered=%d responses=%d errors=%d timeouts=%d rps=%.1f seconds=%.1f",
		label, group, requests, answered, responses, errors, requests-answered, pace, l.seconds)
	if firstError != "" {
		line += ` first_error="` + quote(firstError) + `"`
	}
	return loadResult{line: line, pass: requests > 0 && errors == 0 && missing <= maxErrorRate}
}

// oscorePhase: first, a client whose key is wrong must be refused, by a 4.xx
// or no answer at all (RFC 8613 §8.2: a server that can't decrypt a request
// "MUST stop processing" it and only "MAY" answer). Then the mix, every
// request and response protected, client i with Sender ID i+1.
func (l *loadTest) oscorePhase(label string, maxErrorRate float64) loadResult {
	refused := ""
	// A Sender ID of its own: a mix client's context, made in the same
	// second, would start at the same sequence number (clockSequence), and
	// the server could take it for a replay.
	badID := l.clients
	if l.clients < l.osc.clients {
		badID = l.clients + 1
	}
	if proc, err := l.osc.clientProcessor(badID, true); err != nil {
		refused = err.Error()
	} else if c, err := DialOscore(l.uri, l.pki, 3*time.Second, proc); err == nil {
		r, err := c.Get("/config", int(cbor))
		c.Close()
		// go-coap takes only protected responses, so an error is a refusal.
		if err == nil && !strings.HasPrefix(r.Code, "4.") && r.Code != "timeout" {
			refused = "a request with a wrong OSCORE key got " + r.Code + ", not 4.xx or no answer"
		}
	}
	dial := func(i int) (*Client, error) {
		proc, err := l.osc.clientProcessor(i+1, false)
		if err != nil {
			return nil, err
		}
		return DialOscore(l.uri, l.pki, l.timeout, proc)
	}
	r := l.mix(label, mixOps, dial, false, maxErrorRate)
	if refused == "" {
		return r
	}
	return loadResult{line: r.line + ` oscore_error="` + quote(refused) + `"`}
}
