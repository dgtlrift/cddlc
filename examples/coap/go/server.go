package main

import (
	"bytes"
	"errors"
	"fmt"
	"net"
	"os"
	"strconv"
	"sync"
	"sync/atomic"
	"time"

	model "coap-device-cbor"

	"github.com/plgd-dev/go-coap/v3/dtls"
	"github.com/plgd-dev/go-coap/v3/message"
	"github.com/plgd-dev/go-coap/v3/message/codes"
	"github.com/plgd-dev/go-coap/v3/mux"
	coapnet "github.com/plgd-dev/go-coap/v3/net"
	"github.com/plgd-dev/go-coap/v3/net/oscore"
	"github.com/plgd-dev/go-coap/v3/options"
	"github.com/plgd-dev/go-coap/v3/tcp"
	tcpserver "github.com/plgd-dev/go-coap/v3/tcp/server"
	"github.com/plgd-dev/go-coap/v3/udp"
	udpserver "github.com/plgd-dev/go-coap/v3/udp/server"
)

const (
	senmlCBOR message.MediaType = 112 // application/senml+cbor (RFC 8428)
	cbor      message.MediaType = 60  // application/cbor (RFC 8949)
)

// links is /.well-known/core (RFC 6690): go-coap doesn't make it.
const links = `</3303/0>;ct=112;obs;title="Temperature",</config>;ct=60;title="Device configuration",</stats>;ct=60;title="Requests processed"`

// observer is a client observing /3303/0: its connection and the token its
// notifications carry, and whether a notification to it is on its way.
type observer struct {
	conn  mux.Conn
	token message.Token
	// sending: a notification is out and not yet acknowledged; stale: the
	// pack has changed since it was sent. Both under Device.mu.
	sending, stale bool
}

// Device is the device's state, and the contract's resources over it.
type Device struct {
	mu        sync.Mutex
	pack      model.SenmlPack
	config    model.DeviceConfig
	observers map[string]*observer
	seq       uint32
	ticks     int64
	// Requests processed (/stats).
	posts, puts atomic.Uint64
}

func NewDevice() *Device {
	return &Device{pack: initialPack(), config: defaultConfig(), observers: map[string]*observer{}}
}

// Router maps the contract's URIs to their handlers.
func (d *Device) Router() *mux.Router {
	r := mux.NewRouter()
	must(r.Handle("/.well-known/core", mux.HandlerFunc(d.wellKnownCore)))
	must(r.Handle("/3303/0", mux.HandlerFunc(d.readings)))
	must(r.Handle("/config", mux.HandlerFunc(d.configResource)))
	must(r.Handle("/stats", mux.HandlerFunc(d.stats)))
	return r
}

func must(err error) {
	if err != nil {
		panic(err)
	}
}

func respond(w mux.ResponseWriter, code codes.Code, format message.MediaType, body []byte) {
	_ = w.SetResponse(code, format, bytes.NewReader(body))
}

func status(w mux.ResponseWriter, code codes.Code) {
	_ = w.SetResponse(code, message.TextPlain, nil)
}

// acceptable answers 4.06 when the client accepts only a format this resource doesn't serve.
func acceptable(w mux.ResponseWriter, r *mux.Message, format message.MediaType) bool {
	if accept, err := r.Options().Accept(); err == nil && accept != format {
		status(w, codes.NotAcceptable)
		return false
	}
	return true
}

// supported answers 4.15 when the payload isn't in this resource's format.
func supported(w mux.ResponseWriter, r *mux.Message, format message.MediaType) bool {
	if cf, err := r.Options().ContentFormat(); err != nil || cf != format {
		status(w, codes.UnsupportedMediaType)
		return false
	}
	return true
}

// badRequest answers 4.00 with the decoder's message. The generated Decode
// functions return an error (a *DecodeError saying where and why) for bytes
// that don't decode and for a value that breaks a constraint.
func badRequest(w mux.ResponseWriter, err error) {
	respond(w, codes.BadRequest, message.TextPlain, []byte(err.Error()))
}

func body(r *mux.Message) []byte {
	if r.Body() == nil {
		return nil
	}
	b, _ := r.ReadBody()
	return b
}

func (d *Device) wellKnownCore(w mux.ResponseWriter, r *mux.Message) {
	if r.Code() != codes.GET {
		status(w, codes.MethodNotAllowed)
		return
	}
	respond(w, codes.Content, message.AppLinkFormat, []byte(links))
}

// readings is /3303/0: IPSO Temperature object 3303, instance 0.
func (d *Device) readings(w mux.ResponseWriter, r *mux.Message) {
	switch r.Code() {
	case codes.GET:
		if !acceptable(w, r, senmlCBOR) {
			return
		}
		d.mu.Lock()
		payload, err := d.pack.Encode()
		obs, obsErr := r.Options().Observe()
		key := fmt.Sprintf("%v/%x", w.Conn().RemoteAddr(), []byte(r.Token()))
		switch {
		case obsErr == nil && obs == 0:
			// Register: notifications carry this token, until the client
			// cancels or the connection ends.
			conn := w.Conn()
			d.observers[key] = &observer{conn: conn, token: append(message.Token(nil), r.Token()...)}
			conn.AddOnClose(func() { d.forget(key) })
		case obsErr == nil && obs == 1:
			delete(d.observers, key)
		}
		seq := d.seq
		d.mu.Unlock()
		if err != nil {
			respond(w, codes.InternalServerError, message.TextPlain, []byte(err.Error()))
			return
		}
		respond(w, codes.Content, senmlCBOR, payload)
		if obsErr == nil && obs == 0 {
			w.Message().SetObserve(seq)
		}
	case codes.POST:
		if !supported(w, r, senmlCBOR) {
			return
		}
		pack, err := model.DecodeSenmlPack(body(r))
		if err != nil {
			badRequest(w, err)
			return
		}
		d.posts.Add(1)
		d.replace(pack)
		status(w, codes.Changed)
	default:
		status(w, codes.MethodNotAllowed)
	}
}

// stats is /stats: a device-stats map of the requests processed, for the
// load test's duplicate check (go-coap answers a duplicate itself, without
// calling the handler again).
func (d *Device) stats(w mux.ResponseWriter, r *mux.Message) {
	if r.Code() != codes.GET {
		status(w, codes.MethodNotAllowed)
		return
	}
	if !acceptable(w, r, cbor) {
		return
	}
	payload, err := model.DeviceStats{Posts: d.posts.Load(), Puts: d.puts.Load()}.Encode()
	if err != nil {
		respond(w, codes.InternalServerError, message.TextPlain, []byte(err.Error()))
		return
	}
	respond(w, codes.Content, cbor, payload)
}

func (d *Device) configResource(w mux.ResponseWriter, r *mux.Message) {
	d.mu.Lock()
	defer d.mu.Unlock()
	switch r.Code() {
	case codes.GET:
		if !acceptable(w, r, cbor) {
			return
		}
		payload, err := d.config.Encode()
		if err != nil {
			respond(w, codes.InternalServerError, message.TextPlain, []byte(err.Error()))
			return
		}
		respond(w, codes.Content, cbor, payload)
	case codes.PUT:
		if !supported(w, r, cbor) {
			return
		}
		// Decode checks every constraint (interval .le 3600): a bad value
		// never reaches the device's state.
		c, err := model.DecodeDeviceConfig(body(r))
		if err != nil {
			badRequest(w, err)
			return
		}
		d.config = c
		d.puts.Add(1)
		status(w, codes.Changed)
	default:
		status(w, codes.MethodNotAllowed)
	}
}

func (d *Device) forget(key string) {
	d.mu.Lock()
	delete(d.observers, key)
	d.mu.Unlock()
}

// replace stores a new pack and notifies every observer.
//
// At most one notification per observer is on its way (RFC 7641 §4.5.2):
// over UDP a confirmable one waits for the client's acknowledgement, and a
// client that has gone answers with a reset (RFC 7641 §3.6) or not at all,
// until the retransmissions give up. A change while one is out marks the
// observer stale, and its sender then sends the latest pack. Without that, a
// client that left without deregistering would gather one waiting goroutine
// per change, thousands a second under load.
func (d *Device) replace(p model.SenmlPack) {
	d.mu.Lock()
	defer d.mu.Unlock()
	d.pack = p
	d.seq++
	for k, o := range d.observers {
		if o.sending {
			o.stale = true
			continue
		}
		o.sending = true
		go d.notify(k, o)
	}
}

// notify sends an observer the current pack, and again while it changed
// meanwhile. A failed send drops the observer.
func (d *Device) notify(key string, o *observer) {
	for {
		d.mu.Lock()
		payload, err := d.pack.Encode()
		seq := d.seq
		o.stale = false
		d.mu.Unlock()
		if err == nil {
			m := o.conn.AcquireMessage(o.conn.Context())
			m.SetCode(codes.Content)
			m.SetToken(o.token)
			m.SetContentFormat(senmlCBOR)
			m.SetObserve(seq)
			m.SetBody(bytes.NewReader(payload))
			err = o.conn.WriteMessage(m)
			o.conn.ReleaseMessage(m)
		}
		d.mu.Lock()
		if err != nil {
			if o.conn.Context().Err() == nil {
				// The connection is still up: not a client that has gone.
				logNotifyFailure(key, len(payload), err)
			}
			if d.observers[key] == o {
				delete(d.observers, key)
			}
			o.sending = false
			d.mu.Unlock()
			return
		}
		if !o.stale {
			o.sending = false
			d.mu.Unlock()
			return
		}
		d.mu.Unlock()
	}
}

// notifyFailures counts failed notifications on connections still open, so
// the log shows the first few (why an observer stopped hearing) without one
// line per change under load. A client that left without deregistering
// fails its notifications too, and isn't logged.
var notifyFailures atomic.Int64

func logNotifyFailure(key string, size int, err error) {
	if n := notifyFailures.Add(1); n <= 50 {
		fmt.Fprintf(os.Stderr, "notify %s (%d bytes): %v; observer dropped\n", key, size, err)
	}
}

// tick is the simulated sensor: a new reading, only while observed, so a GET
// after a POST sees what was posted. A real device reads its sensor here, or
// wherever a new value arrives, and calls replace().
func (d *Device) tick() {
	d.mu.Lock()
	n := len(d.observers)
	d.ticks++
	t := d.ticks
	d.mu.Unlock()
	if n > 0 {
		d.replace(reading(t))
	}
}

// Server serves one Device over each transport asked for.
type Server struct {
	URIs    []string
	closers []func()
	stop    chan struct{}
}

// Multicast is a group to serve as well: requests sent to it are answered
// from the server's own address (RFC 7252 §8.2).
type Multicast struct {
	Group *net.UDPAddr
	Iface *net.Interface
}

// StartServer serves the device over each transport. With proc, the UDP
// servers take OSCORE-protected requests (and plain ones); with mc, a UDP
// server also listens on the group.
func StartServer(host string, basePort int, ts []Transport, pki *Pki, tick time.Duration,
	proc *oscore.Processor, mc *Multicast) (*Server, error) {
	d := NewDevice()
	router := d.Router()
	s := &Server{stop: make(chan struct{})}
	udpOpts := []udpserver.Option{options.WithMux(router)}
	if proc != nil {
		udpOpts = append(udpOpts, options.WithOSCORE(proc))
	}
	if mc != nil {
		// Every address, on the group's port, joined to the group.
		l, err := coapnet.NewListenUDP("udp4", fmt.Sprintf(":%d", mc.Group.Port))
		if err != nil {
			return s, err
		}
		if err := l.JoinGroup(mc.Iface, mc.Group); err != nil {
			return s, fmt.Errorf("join %v on %s: %w", mc.Group, mc.Iface.Name, err)
		}
		srv := udp.NewServer(udpOpts...)
		go func() { _ = srv.Serve(l) }()
		s.closers = append(s.closers, func() { srv.Stop(); _ = l.Close() })
	}
	for _, t := range ts {
		port := 0
		if basePort != 0 {
			port = basePort + t.PortOffset
		}
		addr := net.JoinHostPort(host, strconv.Itoa(port))
		var bound net.Addr
		switch t.ID {
		case "udp":
			l, err := coapnet.NewListenUDP("udp", addr)
			if err != nil {
				return s, err
			}
			srv := udp.NewServer(udpOpts...)
			go func() { _ = srv.Serve(l) }()
			s.closers = append(s.closers, func() { srv.Stop(); _ = l.Close() })
			bound = l.LocalAddr()
		case "tcp", "tls":
			var l interface {
				tcpserver.Listener
				Addr() net.Addr
			}
			var err error
			if t.ID == "tcp" {
				l, err = coapnet.NewTCPListener("tcp", addr)
			} else {
				l, err = coapnet.NewTLSListener("tcp", addr, pki.TLSServer())
			}
			if err != nil {
				return s, err
			}
			srv := tcp.NewServer(options.WithMux(router))
			go func() { _ = srv.Serve(l) }()
			s.closers = append(s.closers, func() { srv.Stop(); _ = l.Close() })
			bound = l.Addr()
		case "dtls":
			l, err := coapnet.NewDTLSListener("udp", addr, pki.DTLSServer())
			if err != nil {
				return s, err
			}
			srv := dtls.NewServer(options.WithMux(router))
			go func() { _ = srv.Serve(l) }()
			s.closers = append(s.closers, func() { srv.Stop(); _ = l.Close() })
			bound = l.Addr()
		default:
			return s, errors.New(t.Unsupported)
		}
		s.URIs = append(s.URIs, t.Scheme+"://"+bound.String())
	}
	// The simulated sensor, when asked for (--tick-ms): off by default, so
	// nothing but a client changes the readings.
	if tick <= 0 {
		return s, nil
	}
	go func() {
		ticker := time.NewTicker(tick)
		defer ticker.Stop()
		for {
			select {
			case <-ticker.C:
				d.tick()
			case <-s.stop:
				return
			}
		}
	}()
	return s, nil
}

func (s *Server) Close() {
	close(s.stop)
	for _, c := range s.closers {
		c()
	}
}
