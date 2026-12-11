package main

import (
	"bufio"
	"encoding/hex"
	"os"
	"path/filepath"
	"strconv"
	"strings"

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
	var contexts []*oscore.Context
	for i := 1; i <= clients; i++ {
		c, err := oscore.NewContext(oscore.ContextConfig{
			MasterSecret:     secret,
			MasterSalt:       salt,
			SenderID:         []byte{byte(int(base) + i)},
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
