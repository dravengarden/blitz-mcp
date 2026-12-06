package security

import (
	"encoding/json"
	"regexp"
	"sort"

	"github.com/dravengarden/blitz-mcp/sdk/go/protocol"
)

// Standard pin keys.
const (
	// ToolsListPin pins the canonical tools/list result.
	ToolsListPin = "tools/list"
	// ServerCardPin pins the canonical Server Card.
	ServerCardPin = "server-card"
	// SkillsManifestPin pins the canonical skill manifest entry.
	SkillsManifestPin = "skills/manifest"
	// LockfileVersion is the only supported lockfile version.
	LockfileVersion = 1
)

var pinDigest = regexp.MustCompile(`^sha256:[0-9a-f]{64}$`)

// Lockfile pins canonical snapshots by SHA-256 digest.
type Lockfile struct {
	// Version must be [LockfileVersion].
	Version int `json:"version"`
	// Pins maps a pin key to "sha256:<64 lowercase hex>".
	Pins map[string]string `json:"pins"`
}

// Validate returns [ErrInvalidLockfile] unless the version is 1, pins is
// non-nil, and every pin is a lowercase SHA-256 digest.
func (l Lockfile) Validate() error {
	if l.Version != LockfileVersion || l.Pins == nil {
		return ErrInvalidLockfile
	}
	for _, d := range l.Pins {
		if !pinDigest.MatchString(d) {
			return ErrInvalidLockfile
		}
	}
	return nil
}

// ParseLockfile strictly decodes a lockfile: exactly the members version
// (the integer 1) and pins (an object of digests). Anything else yields
// [ErrInvalidLockfile].
func ParseLockfile(data []byte) (Lockfile, error) {
	raw, err := rawObject(data)
	if err != nil || len(raw) != 2 {
		return Lockfile{}, ErrInvalidLockfile
	}
	if v, ok := raw["version"].(json.Number); !ok || v.String() != "1" {
		return Lockfile{}, ErrInvalidLockfile
	}
	pins, ok := raw["pins"].(map[string]any)
	if !ok {
		return Lockfile{}, ErrInvalidLockfile
	}
	l := Lockfile{Version: LockfileVersion, Pins: make(map[string]string, len(pins))}
	for k, v := range pins {
		s, ok := v.(string)
		if !ok {
			return Lockfile{}, ErrInvalidLockfile
		}
		l.Pins[k] = s
	}
	if err := l.Validate(); err != nil {
		return Lockfile{}, err
	}
	return l, nil
}

// SnapshotDigest returns "sha256:<hex>" over the blitz-conformance-json-v1
// canonical JSON encoding of value.
func SnapshotDigest(value any) (string, error) {
	b, err := protocol.CanonicalJSON(value)
	if err != nil {
		return "", err
	}
	return protocol.Digest(b), nil
}

// CreateLockfile pins every snapshot. It fails if a snapshot cannot be
// canonicalized.
func CreateLockfile(snapshots map[string]any) (Lockfile, error) {
	l := Lockfile{Version: LockfileVersion, Pins: make(map[string]string, len(snapshots))}
	for k, v := range snapshots {
		d, err := SnapshotDigest(v)
		if err != nil {
			return Lockfile{}, err
		}
		l.Pins[k] = d
	}
	return l, nil
}

// DigestMismatchError reports pins that do not match the observed
// snapshots. Its Error() is "digest_mismatch" and it matches
// [ErrDigestMismatch] with errors.Is.
type DigestMismatchError struct {
	// Changed lists, in ascending order, the keys whose pin is missing,
	// unexpected, or different.
	Changed []string
}

// Error returns the bounded reason "digest_mismatch".
func (e *DigestMismatchError) Error() string { return ErrDigestMismatch.Error() }

// Is reports whether target is [ErrDigestMismatch].
func (e *DigestMismatchError) Is(target error) bool { return target == ErrDigestMismatch }

// VerifyLockfile compares every pin with every snapshot. It returns
// [ErrInvalidLockfile] for an invalid lockfile, a *[DigestMismatchError]
// listing the keys in pins ∪ snapshots that are missing, unexpected,
// different, or not canonicalizable, or nil. It never refreshes a pin.
func VerifyLockfile(l Lockfile, snapshots map[string]any) error {
	if err := l.Validate(); err != nil {
		return err
	}
	var changed []string
	for k, v := range snapshots {
		pin, ok := l.Pins[k]
		d, err := SnapshotDigest(v)
		if !ok || err != nil || d != pin {
			changed = append(changed, k)
		}
	}
	for k := range l.Pins {
		if _, ok := snapshots[k]; !ok {
			changed = append(changed, k)
		}
	}
	if len(changed) == 0 {
		return nil
	}
	sort.Strings(changed)
	return &DigestMismatchError{Changed: changed}
}

// VerifySnapshot checks one snapshot against its pin for incremental use.
// It returns [ErrInvalidLockfile], a *[DigestMismatchError] naming key when
// the pin is missing or differs, or nil.
func VerifySnapshot(l Lockfile, key string, snapshot any) error {
	if err := l.Validate(); err != nil {
		return err
	}
	pin, ok := l.Pins[key]
	d, err := SnapshotDigest(snapshot)
	if !ok || err != nil || d != pin {
		return &DigestMismatchError{Changed: []string{key}}
	}
	return nil
}
