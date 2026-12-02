// Package writes implements Blitz MCP operation identity, canonical
// fingerprinting, and an in-memory idempotent receipt store.
package writes

import (
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"fmt"
	"regexp"
	"sync"
	"time"
)

var (
	opIDRe   = regexp.MustCompile(`^[A-Za-z0-9._:-]{1,128}$`)
	domainRe = regexp.MustCompile(`^[a-z][a-z0-9_.-]{0,63}$`)
)

type WriteError struct {
	Code         string
	Hint         string
	Retryable    bool
	RetryAfterMS *uint64
}

func (e *WriteError) Error() string {
	if e.Hint != "" {
		return fmt.Sprintf("%s: %s", e.Code, e.Hint)
	}
	return e.Code
}

func ParseOperationID(raw string) (string, error) {
	if !opIDRe.MatchString(raw) {
		return "", &WriteError{
			Code: "invalid_argument",
			Hint: "operation must be 1..=128 ASCII characters from [A-Za-z0-9._:-]",
		}
	}
	return raw, nil
}

func ValidateDomain(raw string) (string, error) {
	if !domainRe.MatchString(raw) {
		return "", &WriteError{
			Code: "invalid_argument",
			Hint: "domain must be 1..=64 lowercase ASCII characters starting with [a-z]",
		}
	}
	return raw, nil
}

func OperationFingerprint(scopeKey, domain, kind, target string, canonicalPayload []byte) string {
	h := sha256.New()
	var lenBuf [8]byte
	for _, part := range []string{scopeKey, domain, kind, target} {
		binary.BigEndian.PutUint64(lenBuf[:], uint64(len(part)))
		h.Write(lenBuf[:])
		h.Write([]byte(part))
	}
	binary.BigEndian.PutUint64(lenBuf[:], uint64(len(canonicalPayload)))
	h.Write(lenBuf[:])
	h.Write(canonicalPayload)
	return "sha256:" + hex.EncodeToString(h.Sum(nil))
}

type ReceiptStatus string

const (
	StatusUnknown   ReceiptStatus = "unknown"
	StatusPending   ReceiptStatus = "pending"
	StatusCommitted ReceiptStatus = "committed"
	StatusAborted   ReceiptStatus = "aborted"
)

type ReceiptRecord struct {
	Operation    string        `json:"operation"`
	Domain       string        `json:"domain,omitempty"`
	Fingerprint  string        `json:"fingerprint,omitempty"`
	Status       ReceiptStatus `json:"status"`
	RecordedAtMS int64         `json:"recorded_at_ms"`
	Value        any           `json:"value,omitempty"`
	Error        *WriteError   `json:"error,omitempty"`
}

type ClaimKind string

const (
	Claimed          ClaimKind = "claimed"
	InFlight         ClaimKind = "in_flight"
	AlreadyCommitted ClaimKind = "already_committed"
	AlreadyAborted   ClaimKind = "already_aborted"
)

type receiptKey struct {
	scope  string
	domain string
	op     string
}

type MemoryReceiptStore struct {
	mu      sync.Mutex
	records map[receiptKey]*ReceiptRecord
}

func NewMemoryReceiptStore() *MemoryReceiptStore {
	return &MemoryReceiptStore{records: map[receiptKey]*ReceiptRecord{}}
}

func (s *MemoryReceiptStore) Claim(scopeKey, domain, operation, fingerprint string) (ClaimKind, *ReceiptRecord, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	k := receiptKey{scopeKey, domain, operation}
	existing, ok := s.records[k]
	if !ok {
		s.records[k] = &ReceiptRecord{
			Operation:    operation,
			Domain:       domain,
			Fingerprint:  fingerprint,
			Status:       StatusPending,
			RecordedAtMS: time.Now().UnixMilli(),
		}
		return Claimed, nil, nil
	}
	if existing.Fingerprint != fingerprint {
		return "", nil, &WriteError{
			Code: "operation_conflict",
			Hint: "operation ID was already used with different inputs",
		}
	}
	cp := *existing
	switch existing.Status {
	case StatusPending:
		return InFlight, &cp, nil
	case StatusCommitted:
		return AlreadyCommitted, &cp, nil
	default:
		return AlreadyAborted, &cp, nil
	}
}

func (s *MemoryReceiptStore) Commit(scopeKey, domain, operation string, value any) (*ReceiptRecord, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	rec, ok := s.records[receiptKey{scopeKey, domain, operation}]
	if !ok {
		return nil, &WriteError{Code: "backend_error", Hint: "missing pending claim"}
	}
	if rec.Status == StatusPending {
		rec.Status = StatusCommitted
		rec.Value = value
		rec.RecordedAtMS = time.Now().UnixMilli()
	}
	cp := *rec
	return &cp, nil
}

func (s *MemoryReceiptStore) Abort(scopeKey, domain, operation string, errVal *WriteError) (*ReceiptRecord, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	rec, ok := s.records[receiptKey{scopeKey, domain, operation}]
	if !ok {
		return nil, &WriteError{Code: "backend_error", Hint: "missing pending claim"}
	}
	if rec.Status == StatusPending {
		rec.Status = StatusAborted
		rec.Error = errVal
		rec.RecordedAtMS = time.Now().UnixMilli()
	}
	cp := *rec
	return &cp, nil
}

func (s *MemoryReceiptStore) Get(scopeKey, domain, operation string) ReceiptRecord {
	s.mu.Lock()
	defer s.mu.Unlock()
	rec, ok := s.records[receiptKey{scopeKey, domain, operation}]
	if !ok {
		return ReceiptRecord{
			Operation:    operation,
			Domain:       domain,
			Status:       StatusUnknown,
			RecordedAtMS: time.Now().UnixMilli(),
		}
	}
	return *rec
}
