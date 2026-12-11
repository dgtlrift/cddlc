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

// Client is the contract's client against one server URI (coaps+tcp://host:port).
type Client struct {
	cc      conn
	timeout time.Duration
}

func Dial(raw string, pki *Pki, timeout time.Duration) (*Client, error) {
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
	var cc conn
	switch t.ID {
	case "udp":
		cc, err = udp.Dial(u.Host)
	case "dtls":
		cc, err = dtls.Dial(u.Host, pki.DTLSClient(u.Hostname()))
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

func (c *Client) do(req *pool.Message, err error) (Reply, error) {
	if err != nil {
		return Reply{}, err
	}
	defer c.cc.ReleaseMessage(req)
	resp, err := c.cc.Do(req)
	if errors.Is(err, context.DeadlineExceeded) {
		return Reply{Code: "timeout", Format: -1}, nil
	}
	if err != nil {
		return Reply{}, err
	}
	return replyOf(resp), nil
}

func (c *Client) ctx() (context.Context, context.CancelFunc) {
	return context.WithTimeout(context.Background(), c.timeout)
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
