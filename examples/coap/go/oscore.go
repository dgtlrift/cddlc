package main

import (
	"bufio"
	"encoding/hex"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"time"

	"github.com/plgd-dev/go-coap/v3/net/oscore"
)

// LoadOscore reads DIR/oscore.conf (pki/make-pki.sh DIR oscore): client i (1
// to clients) has Sender ID i, one byte, and the server's Sender ID toward it
// is server_id_base + i. Every Sender ID is distinct, as RFC 8613 §3.3
// requires (go-coap refuses two contexts with one Sender Key).
// AES-CCM-16-64-128 (go-coap's default) and HKDF-SHA-256. It returns a
// processor with a context per client that also takes plain requests, or nil
// without oscore.conf.
func LoadOscore(dir string) (*oscore.Processor, error) {
	conf, err := readOscoreConf(dir)
	if conf == nil || err != nil {
		return nil, err
	}
	secret, salt, base, clients := conf.secret, conf.salt, conf.base, conf.clients
	var contexts []*oscore.Context
	for i := 1; i <= clients; i++ {
		c, err := oscore.NewContext(oscore.ContextConfig{
			MasterSecret:     secret,
			MasterSalt:       salt,
			SenderID:         []byte{byte(base + i)},
			RecipientID:      []byte{byte(i)},
			ReplayWindowSize: 32,
			// A test server: its state is in memory, and a restart starts
			// over (RFC 8613 Appendix B). A real device persists both.
			UnsafeVolatileSenderSequence: true,
			AcceptReplayStateLoss:        true,
		})
		if err != nil {
			return nil, err
		}
		contexts = append(contexts, c)
	}
	return oscore.NewProcessor(oscore.ProcessorConfig{
		Contexts:        contexts,
		PlaintextPolicy: oscore.PlaintextAllowed,
	})
}

// oscoreConf is DIR/oscore.conf.
type oscoreConf struct {
	secret, salt []byte
	base         int // server_id_base: the server's Sender ID toward client i is base + i
	clients      int
}

// readOscoreConf reads DIR/oscore.conf, or returns nil without one.
func readOscoreConf(dir string) (*oscoreConf, error) {
	if dir == "" {
		return nil, nil
	}
	f, err := os.Open(filepath.Join(dir, "oscore.conf"))
	if os.IsNotExist(err) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	defer f.Close()
	kv := map[string]string{}
	sc := bufio.NewScanner(f)
	for sc.Scan() {
		line := sc.Text()
		if k, v, ok := strings.Cut(line, "="); ok && !strings.HasPrefix(line, "#") {
			kv[strings.TrimSpace(k)] = strings.TrimSpace(v)
		}
	}
	secret, err := hex.DecodeString(kv["master_secret"])
	if err != nil {
		return nil, err
	}
	salt, _ := hex.DecodeString(kv["master_salt"])
	base, _ := strconv.ParseUint(kv["server_id_base"], 16, 8)
	clients, _ := strconv.Atoi(kv["clients"])
	return &oscoreConf{secret: secret, salt: salt, base: int(base), clients: clients}, nil
}

// clientProcessor is client i's side (1 to clients): Sender ID i, and the
// server's Sender ID toward it as its Recipient ID. Its one context protects
// every request, and only protected responses are taken. wrongKey flips a bit
// of the master secret, so the server can't decrypt.
func (c *oscoreConf) clientProcessor(i int, wrongKey bool) (*oscore.Processor, error) {
	secret := append([]byte(nil), c.secret...)
	if wrongKey && len(secret) > 0 {
		secret[0] ^= 1
	}
	ctx, err := oscore.NewContext(oscore.ContextConfig{
		MasterSecret:                 secret,
		MasterSalt:                   c.salt,
		SenderID:                     []byte{byte(i)},
		RecipientID:                  []byte{byte(c.base + i)},
		SenderSequenceNumber:         clockSequence(),
		ReplayWindowSize:             32,
		UnsafeVolatileSenderSequence: true,
		AcceptReplayStateLoss:        true,
	})
	if err != nil {
		return nil, err
	}
	return oscore.NewProcessor(oscore.ProcessorConfig{Contexts: []*oscore.Context{ctx}})
}

// clockSequence is where a load client's sequence numbers start. A server
// remembers the sequence numbers it has seen from a Sender ID, so a later
// load test (another run, or another app's) mustn't start over at 0: it
// starts from the clock, 10,000 numbers a second, above what an earlier one
// could have used. It wraps every ~2.3 days. The Java app does the same.
func clockSequence() uint64 {
	return uint64(time.Now().Unix()%200_000) * 10_000
}
