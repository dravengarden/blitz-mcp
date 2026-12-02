// Package frame implements the HMAC-SHA256 authenticated Blitz frame protocol.
package frame

import (
	"crypto/hmac"
	"crypto/sha256"
)

const MaxFrameBytes = 1 << 20

type Role string

const (
	RoleHost    Role = "host"
	RoleSandbox Role = "sandbox"
)

type Refusal string

const (
	RefusalNone            Refusal = ""
	RefusalOversize        Refusal = "oversize"
	RefusalBadAuth         Refusal = "bad_auth"
	RefusalWrongRole       Refusal = "wrong_role"
	RefusalStaleGeneration Refusal = "stale_generation"
	RefusalUnknownCall     Refusal = "unknown_call"
	RefusalLate            Refusal = "late"
	RefusalDuplicate       Refusal = "duplicate"
	RefusalOutOfOrder      Refusal = "out_of_order"
	RefusalIncomplete      Refusal = "incomplete"
	RefusalIDReuse         Refusal = "id_reuse"
	RefusalCapacity        Refusal = "capacity"
)

type Body struct {
	Type      string
	Call      uint64
	Operation string
	Seq       uint64
	Data      []byte
	Count     uint64
	Code      string
}

type Frame struct {
	Generation uint64
	Role       Role
	Body       Body
}

type Event struct {
	Type string
	Call uint64
	Data []byte
	Code string
}

type callEntry struct {
	open    bool
	nextSeq uint64
	data    []byte
}

type Channel struct {
	generation    uint64
	hostSecret    []byte
	sandboxSecret []byte
	maxInflight   int
	nextCall      uint64
	calls         map[uint64]*callEntry
	Recorded      uint64
}

func NewChannel(generation uint64, hostSecret, sandboxSecret []byte, maxInflight int) *Channel {
	return &Channel{
		generation:    generation,
		hostSecret:    append([]byte(nil), hostSecret...),
		sandboxSecret: append([]byte(nil), sandboxSecret...),
		maxInflight:   maxInflight,
		nextCall:      1,
		calls:         map[uint64]*callEntry{},
	}
}

func MAC(secret, body []byte) []byte {
	m := hmac.New(sha256.New, secret)
	m.Write(body)
	return m.Sum(nil)
}

func ConstantTimeEq(a, b []byte) bool { return hmac.Equal(a, b) }

func CheckLength(n uint32) (int, Refusal) {
	if int(n) > MaxFrameBytes {
		return 0, RefusalOversize
	}
	return int(n), RefusalNone
}

func (c *Channel) inflight() int {
	n := 0
	for _, e := range c.calls {
		if e.open {
			n++
		}
	}
	return n
}

func (c *Channel) Open() (uint64, Refusal) {
	if c.inflight() >= c.maxInflight {
		return 0, RefusalCapacity
	}
	id := c.nextCall
	c.nextCall++
	c.calls[id] = &callEntry{open: true}
	return id, RefusalNone
}

func (c *Channel) OpenAs(id uint64) Refusal {
	if _, exists := c.calls[id]; exists || id < c.nextCall {
		return RefusalIDReuse
	}
	if c.inflight() >= c.maxInflight {
		return RefusalCapacity
	}
	c.nextCall = id + 1
	c.calls[id] = &callEntry{open: true}
	return RefusalNone
}

func (c *Channel) Cancel(id uint64) bool {
	e, ok := c.calls[id]
	if !ok || !e.open {
		return false
	}
	e.open = false
	e.data = nil
	return true
}

func (c *Channel) Disconnect() {
	for _, e := range c.calls {
		if e.open {
			e.open = false
			e.data = nil
		}
	}
}

func allowedFrom(b Body, role Role) bool {
	if b.Type == "call" {
		return role == RoleSandbox
	}
	return (b.Type == "chunk" || b.Type == "end" || b.Type == "fail") && role == RoleHost
}

func (c *Channel) Deliver(f Frame, rawBody, tag []byte) (Event, Refusal) {
	secret := c.hostSecret
	if f.Role == RoleSandbox {
		secret = c.sandboxSecret
	}
	if !ConstantTimeEq(MAC(secret, rawBody), tag) {
		return Event{}, RefusalBadAuth
	}
	if !allowedFrom(f.Body, f.Role) {
		return Event{}, RefusalWrongRole
	}
	if f.Generation != c.generation {
		c.Recorded++
		return Event{}, RefusalStaleGeneration
	}
	if f.Body.Type == "call" {
		if r := c.OpenAs(f.Body.Call); r != RefusalNone {
			return Event{}, r
		}
		return Event{Type: "accepted"}, RefusalNone
	}
	e, ok := c.calls[f.Body.Call]
	if !ok {
		c.Recorded++
		return Event{}, RefusalUnknownCall
	}
	if !e.open {
		c.Recorded++
		return Event{}, RefusalLate
	}
	switch f.Body.Type {
	case "chunk":
		if f.Body.Seq < e.nextSeq {
			return Event{}, RefusalDuplicate
		}
		if f.Body.Seq > e.nextSeq {
			return Event{}, RefusalOutOfOrder
		}
		e.nextSeq++
		e.data = append(e.data, f.Body.Data...)
		return Event{Type: "accepted"}, RefusalNone
	case "end":
		if f.Body.Count != e.nextSeq {
			return Event{}, RefusalIncomplete
		}
		e.open = false
		out := append([]byte(nil), e.data...)
		e.data = nil
		return Event{Type: "released", Call: f.Body.Call, Data: out}, RefusalNone
	case "fail":
		e.open = false
		e.data = nil
		return Event{Type: "failed", Call: f.Body.Call, Code: f.Body.Code}, RefusalNone
	default:
		return Event{}, RefusalWrongRole
	}
}
