package main

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"net/url"
	"regexp"
	"time"

	"github.com/plgd-dev/go-coap/v3/dtls"
	"github.com/plgd-dev/go-coap/v3/message"
	"github.com/plgd-dev/go-coap/v3/message/codes"
	"github.com/plgd-dev/go-coap/v3/message/pool"
	"github.com/plgd-dev/go-coap/v3/mux"
	"github.com/plgd-dev/go-coap/v3/net/blockwise"
	"github.com/plgd-dev/go-coap/v3/net/oscore"
	"github.com/plgd-dev/go-coap/v3/options"
	"github.com/plgd-dev/go-coap/v3/tcp"
	"github.com/plgd-dev/go-coap/v3/udp"
)

// conn is what the UDP, DTLS and TCP client connections all have.
type conn interface {
	mux.Conn
	NewGetRequest(ctx context.Context, path string, opts ...message.Option) (*pool.Message, error)
	NewPutRequest(ctx context.Context, path string, cf message.MediaType, payload io.ReadSeeker, opts ...message.Option) (*pool.Message, error)
	NewPostRequest(ctx context.Context, path string, cf message.MediaType, payload io.ReadSeeker, opts ...message.Option) (*pool.Message, error)
}

// Reply is a response: its code (2.05), Content-Format and payload.
type Reply struct {
	Code    string
	Format  int
	Payload []byte
}

func (r Reply) Text() string { return string(r.Payload) }

// dotted is a CoAP code as RFC 7252 writes it: 2.05, 4.00.
func dotted(c codes.Code) string { return fmt.Sprintf("%d.%02d", uint8(c)>>5, uint8(c)&0x1f) }

func replyOf(m *pool.Message) Reply {
	r := Reply{Code: dotted(m.Code()), Format: -1}
	if cf, err := m.ContentFormat(); err == nil {
		r.Format = int(cf)
	}
	if m.Body() != nil {
		r.Payload, _ = m.ReadBody()
	}
	return r
}

// blocks512 starts a blockwise transfer over UDP or DTLS with 512-byte blocks,
// not go-coap's 1024: Californium and libcoap both ask for 512 in their 2.31
// Continue (RFC 7959 §2.3), and that renegotiation fails both ways.
//   - go-coap v3.9.2 sends the next block from the wrong offset (num × new
//     size + new size: 512, not the 1024 it sent), and Californium answers
//     4.08. Fixed in v3.10.0.
//   - libcoap 4.3.5b, once go-coap moves to 512 correctly (v3.10.0), answers
//     the last block with an empty ACK and never sends the response.
//
// Starting at 512 leaves nothing to renegotiate.
var blocks512 = options.WithBlockwise(true, blockwise.SZX512, 3*time.Second)

// Client is the contract's client against one server URI (coaps+tcp://host:port).
type Client struct {
	cc      conn
	timeout time.Duration
	// non sends the requests non-confirmable (UDP and DTLS; the load test's
	// /non phase).
	non bool
}

func Dial(raw string, pki *Pki, timeout time.Duration) (*Client, error) {
	return dial(raw, pki, timeout, nil)
}

// DialOscore is Dial over UDP with every request OSCORE-protected by osc
// (RFC 8613), and only protected responses taken.
func DialOscore(raw string, pki *Pki, timeout time.Duration, osc *oscore.Processor) (*Client, error) {
	return dial(raw, pki, timeout, osc)
}

func dial(raw string, pki *Pki, timeout time.Duration, osc *oscore.Processor) (*Client, error) {
	u, err := url.Parse(raw)
	if err != nil {
		return nil, err
	}
	t, err := transportByScheme(u)
	if err != nil {
		return nil, err
	}
	if t.Unsupported != "" {
		return nil, errors.New(t.Unsupported)
	}
	if t.Secure && pki == nil {
		return nil, fmt.Errorf("%s needs certificates: --pki DIR", t.ID)
	}
	// The connection lives as long as the context it's given
	// (options.WithContext), so it gets none: each request has its own timeout.
	if osc != nil && t.ID != "udp" {
		return nil, fmt.Errorf("OSCORE over %s: the load test uses it over UDP only", t.ID)
	}
	var cc conn
	switch t.ID {
	case "udp":
		if osc != nil {
			cc, err = udp.Dial(u.Host, blocks512, options.WithOSCORE(osc))
		} else {
			cc, err = udp.Dial(u.Host, blocks512)
		}
	case "dtls":
		cc, err = dtls.Dial(u.Host, pki.DTLSClient(u.Hostname()), blocks512)
	case "tcp":
		cc, err = tcp.Dial(u.Host)
	case "tls":
		cc, err = tcp.Dial(u.Host, options.WithTLS(pki.TLSClient(u.Hostname())))
	}
	if err != nil {
		return nil, err
	}
	return &Client{cc: cc, timeout: timeout}, nil
}

func (c *Client) Close() { _ = c.cc.Close() }

// closed is true once the connection has ended (the peer closed it).
func (c *Client) closed() bool {
	select {
	case <-c.cc.Done():
		return true
	default:
		return false
	}
}

func (c *Client) do(req *pool.Message, err error) (Reply, error) {
	if err != nil {
		return Reply{}, err
	}
	if c.non {
		req.SetType(message.NonConfirmable)
	}
	defer c.cc.ReleaseMessage(req)
	resp, err := c.cc.Do(req)
	if errors.Is(err, context.DeadlineExceeded) {
		// A connection that has closed fails each request at once, with the
		// same error as a timeout: say which it was.
		if c.closed() {
			return Reply{}, errors.New("connection closed")
		}
		return Reply{Code: "timeout", Format: -1}, nil
	}
	if err != nil {
		return Reply{}, err
	}
	return replyOf(resp), nil
}

// ctx is a request's context. It runs out at the timeout rather than being
// canceled when the request returns: go-coap v3.9.2 ends the whole DTLS
// session, saying nothing, when a datagram arrives for a request whose context
// was canceled (a late block of a blockwise transfer, say). The returned
// cancel does nothing; the timeout releases the context. Fixed in v3.10.0.
func (c *Client) ctx() (context.Context, context.CancelFunc) {
	ctx, cancel := context.WithTimeout(context.Background(), c.timeout)
	_ = cancel
	return ctx, func() {}
}

// Get sends a GET, with Accept when accept >= 0.
func (c *Client) Get(path string, accept int) (Reply, error) {
	ctx, cancel := c.ctx()
	defer cancel()
	req, err := c.cc.NewGetRequest(ctx, path)
	if err == nil && accept >= 0 {
		req.SetAccept(message.MediaType(accept))
	}
	return c.do(req, err)
}

func (c *Client) Put(path string, payload []byte, format message.MediaType) (Reply, error) {
	ctx, cancel := c.ctx()
	defer cancel()
	return c.do(c.cc.NewPutRequest(ctx, path, format, bytes.NewReader(payload)))
}

func (c *Client) Post(path string, payload []byte, format message.MediaType) (Reply, error) {
	ctx, cancel := c.ctx()
	defer cancel()
	return c.do(c.cc.NewPostRequest(ctx, path, format, bytes.NewReader(payload)))
}

var linkRE = regexp.MustCompile(`<([^>]*)>`)

// Discover returns the links in /.well-known/core.
func (c *Client) Discover() ([]string, error) {
	r, err := c.Get("/.well-known/core", -1)
	if err != nil {
		return nil, err
	}
	var out []string
	for _, m := range linkRE.FindAllStringSubmatch(r.Text(), -1) {
		out = append(out, m[1])
	}
	return out, nil
}

// Observe returns the first count notifications of path's observation, then
// cancels it. After each notification but the last, between runs, when it
// isn't nil (the scenario POSTs there, so the next notification comes).
func (c *Client) Observe(path string, count int, wait time.Duration, between func()) ([]Reply, error) {
	got := make(chan Reply, 16)
	ctx, cancel := context.WithTimeout(context.Background(), wait)
	defer cancel()
	obs, err := c.cc.Observe(ctx, path, func(n *pool.Message) {
		select {
		case got <- replyOf(n):
		default:
		}
	})
	if err != nil {
		return nil, err
	}
	var out []Reply
	for len(out) < count {
		select {
		case r := <-got:
			out = append(out, r)
			if len(out) < count && between != nil {
				between()
			}
		case <-ctx.Done():
			count = len(out)
		}
	}
	cctx, ccancel := c.ctx()
	defer ccancel()
	_ = obs.Cancel(cctx)
	return out, nil
}

func parseURL(s string) (*url.URL, error) { return url.Parse(s) }
