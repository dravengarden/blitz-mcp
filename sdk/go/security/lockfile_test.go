package security_test

import (
	"crypto/sha256"
	"errors"
	"fmt"
	"math"
	"reflect"
	"testing"

	"github.com/dravengarden/blitz-mcp/sdk/go/security"
)

func snapshots() map[string]any {
	return map[string]any{
		security.ToolsListPin:      map[string]any{"resultType": "complete", "tools": []any{map[string]any{"name": "lookup"}}},
		security.ServerCardPin:     map[string]any{"name": "example.test/sample", "version": "2.0.0"},
		security.SkillsManifestPin: map[string]any{"uri": "skill://samples/sample-notes/SKILL.md"},
	}
}

func mismatch(t *testing.T, err error) []string {
	t.Helper()
	var m *security.DigestMismatchError
	if !errors.As(err, &m) || !errors.Is(err, security.ErrDigestMismatch) || err.Error() != "digest_mismatch" {
		t.Fatalf("expected digest mismatch, got %v", err)
	}
	return m.Changed
}

func TestLockfile(t *testing.T) {
	l, err := security.CreateLockfile(snapshots())
	if err != nil {
		t.Fatal(err)
	}
	if err := l.Validate(); err != nil || len(l.Pins) != 3 {
		t.Fatalf("created lockfile invalid: %v", err)
	}
	digest, err := security.SnapshotDigest(map[string]any{"b": 1, "a": "x"})
	if want := fmt.Sprintf("sha256:%x", sha256.Sum256([]byte(`{"a":"x","b":1}`))); err != nil || digest != want {
		t.Fatalf("digest %q %v; want %q", digest, err, want)
	}
	if err := security.VerifyLockfile(l, snapshots()); err != nil {
		t.Fatal(err)
	}

	changed := snapshots()
	changed[security.ToolsListPin] = map[string]any{"resultType": "complete", "tools": []any{}}
	if got := mismatch(t, security.VerifyLockfile(l, changed)); !reflect.DeepEqual(got, []string{security.ToolsListPin}) {
		t.Fatalf("changed: %v", got)
	}

	extra := snapshots()
	delete(extra, security.SkillsManifestPin)
	if got := mismatch(t, security.VerifyLockfile(l, extra)); !reflect.DeepEqual(got, []string{security.SkillsManifestPin}) {
		t.Fatalf("extra pin: %v", got)
	}

	missing := security.Lockfile{Version: 1, Pins: map[string]string{security.ToolsListPin: l.Pins[security.ToolsListPin]}}
	if got := mismatch(t, security.VerifyLockfile(missing, snapshots())); !reflect.DeepEqual(got, []string{security.ServerCardPin, security.SkillsManifestPin}) {
		t.Fatalf("missing pins: %v", got)
	}

	uncanonical := snapshots()
	uncanonical[security.ServerCardPin] = math.Pi
	if got := mismatch(t, security.VerifyLockfile(l, uncanonical)); !reflect.DeepEqual(got, []string{security.ServerCardPin}) {
		t.Fatalf("uncanonical snapshot must fail closed: %v", got)
	}
	if _, err := security.CreateLockfile(uncanonical); err == nil {
		t.Fatal("cannot pin an uncanonical snapshot")
	}

	if err := security.VerifySnapshot(l, security.ServerCardPin, snapshots()[security.ServerCardPin]); err != nil {
		t.Fatal(err)
	}
	if got := mismatch(t, security.VerifySnapshot(l, "other", map[string]any{})); !reflect.DeepEqual(got, []string{"other"}) {
		t.Fatalf("unpinned snapshot: %v", got)
	}

	for _, bad := range []security.Lockfile{{Version: 2, Pins: l.Pins}, {Version: 1}, {Version: 1, Pins: map[string]string{"k": "sha256:ABC"}}} {
		if err := security.VerifyLockfile(bad, snapshots()); !errors.Is(err, security.ErrInvalidLockfile) || err.Error() != "invalid_lockfile" {
			t.Errorf("%+v: got %v", bad, err)
		}
		if err := security.VerifySnapshot(bad, "k", nil); !errors.Is(err, security.ErrInvalidLockfile) {
			t.Errorf("%+v: got %v", bad, err)
		}
	}
}

func TestParseLockfile(t *testing.T) {
	pin := "sha256:" + "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
	l, err := security.ParseLockfile([]byte(`{"version":1,"pins":{"tools/list":"` + pin + `"}}`))
	if err != nil || l.Pins[security.ToolsListPin] != pin {
		t.Fatalf("got %+v %v", l, err)
	}
	for _, raw := range []string{
		`{"version":1.0,"pins":{}}`,
		`{"version":"1","pins":{}}`,
		`{"version":2,"pins":{}}`,
		`{"version":1}`,
		`{"version":1,"pins":[]}`,
		`{"version":1,"pins":{"k":1}}`,
		`{"version":1,"pins":{"k":"sha256:` + "0123456789ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef" + `"}}`,
		`{"version":1,"pins":{},"extra":true}`,
		`not json`,
	} {
		if _, err := security.ParseLockfile([]byte(raw)); !errors.Is(err, security.ErrInvalidLockfile) {
			t.Errorf("%s: got %v", raw, err)
		}
	}
}
