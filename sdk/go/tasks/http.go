package tasks

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"mime"
	"net/http"
)

// HTTPResultTransport preserves task alternate results from JSON and SSE
// responses before the official SDK decodes them. The caller's transport
// remains responsible for authentication and connection policy.
type HTTPResultTransport struct {
	Base     http.RoundTripper
	MaxBytes int64
}

func (t HTTPResultTransport) RoundTrip(req *http.Request) (*http.Response, error) {
	transport := t.Base
	if transport == nil {
		transport = http.DefaultTransport
	}
	res, err := transport.RoundTrip(req)
	if err != nil {
		return nil, err
	}
	maxBytes := t.MaxBytes
	if maxBytes <= 0 {
		maxBytes = 16 << 20
	}
	typ, _, _ := mime.ParseMediaType(res.Header.Get("Content-Type"))
	switch typ {
	case "application/json":
		b, err := io.ReadAll(io.LimitReader(res.Body, maxBytes+1))
		_ = res.Body.Close()
		if err != nil {
			return nil, err
		}
		if int64(len(b)) > maxBytes {
			return nil, fmt.Errorf("MCP result exceeds limit")
		}
		b = preserveEnvelope(b)
		res.Body = io.NopCloser(bytes.NewReader(b))
		res.ContentLength = int64(len(b))
		res.Header.Del("Content-Length")
	case "text/event-stream":
		res.Body = &eventBody{source: res.Body, reader: bufio.NewReader(res.Body), maxBytes: maxBytes}
		res.ContentLength = -1
		res.Header.Del("Content-Length")
	}
	return res, nil
}
func preserveEnvelope(raw []byte) []byte {
	var envelope map[string]json.RawMessage
	if json.Unmarshal(raw, &envelope) != nil {
		return raw
	}
	result, changed := PreserveResultJSON(envelope["result"])
	if !changed {
		return raw
	}
	envelope["result"] = result
	b, err := json.Marshal(envelope)
	if err != nil {
		return raw
	}
	return b
}

type eventBody struct {
	source   io.ReadCloser
	reader   *bufio.Reader
	pending  []byte
	maxBytes int64
	terminal error
}

func (b *eventBody) Close() error { return b.source.Close() }
func (b *eventBody) Read(dst []byte) (int, error) {
	if len(dst) == 0 {
		return 0, nil
	}
	if len(b.pending) == 0 {
		if b.terminal != nil {
			return 0, b.terminal
		}
		var event, other, data bytes.Buffer
		for {
			line, err := b.reader.ReadSlice('\n')
			if int64(event.Len()+len(line)) > b.maxBytes {
				return 0, fmt.Errorf("MCP event exceeds limit")
			}
			// ReadSlice can return a fragment of a long line. ReadLine separately
			// is unnecessary: accumulate fragments until the newline.
			event.Write(line)
			if errors.Is(err, bufio.ErrBufferFull) {
				continue
			}
			if err != nil {
				b.terminal = err
				break
			}
			if bytes.Equal(line, []byte("\n")) || bytes.Equal(line, []byte("\r\n")) {
				break
			}
		}
		raw := event.Bytes()
		if len(raw) == 0 {
			return 0, b.terminal
		}
		for _, line := range bytes.Split(raw, []byte("\n")) {
			trimmed := bytes.TrimSuffix(line, []byte("\r"))
			if rest, yes := bytes.CutPrefix(trimmed, []byte("data:")); yes {
				if data.Len() > 0 {
					data.WriteByte('\n')
				}
				data.Write(bytes.TrimPrefix(rest, []byte(" ")))
			} else if len(trimmed) > 0 {
				other.Write(trimmed)
				other.WriteByte('\n')
			}
		}
		if data.Len() > 0 {
			modified := preserveEnvelope(data.Bytes())
			if !bytes.Equal(modified, data.Bytes()) {
				other.WriteString("data: ")
				other.Write(modified)
				other.WriteString("\n\n")
				b.pending = other.Bytes()
			} else {
				b.pending = raw
			}
		} else {
			b.pending = raw
		}
	}
	n := copy(dst, b.pending)
	b.pending = b.pending[n:]
	return n, nil
}
